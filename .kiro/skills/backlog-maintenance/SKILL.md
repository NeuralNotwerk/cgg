---
name: backlog-maintenance
description: How to maintain, audit, prioritize and burn down BACKLOG.md in the cgg repo with subagents — completion audits to ICD 203 sourcing standards (delete finished items, never mark them), the priority keys (language reach, then hit rate, then feature use), and running a work round (broad changes first and serially, language-local work in parallel, worktrees on /scratch, cgg-on-cgg before and after every change, focused tests and never the full corpus, a 30-minute /loop check-in that messages stalled agents, kills hung binaries, relaunches wedged stages, merges finished stages and launches the next). Trigger when asked to review, clean up, prioritize or work through the backlog, to "do all P0/P1 items", or to fan out agents over backlog items.
---

# backlog-maintenance — audit, prioritize, burn down

`BACKLOG.md` lists work that is known and deferred. It stays true only if
finished items are **deleted** (their record is the CHANGELOG and git
history), partly finished ones are **narrowed** to what remains, and the
order says what to do next. This skill covers the three jobs: audit,
prioritize, and run a work round.

## 1. Audit for completion (ICD 203 standard)

Split the file into slices at `##`/`###` boundaries (about 80–180 bullets
each; corpus-addition lists can be one slice) and give each slice to one
reviewer agent, at most nine at a time. Copy each slice to
`target/scratch/<round>/slice_<X>.md`; reviewers write
`slice_<X>.new.md` and `report_<X>.md` and **never edit BACKLOG.md**. You
splice the slices back (check `cat slice_*.md` reproduces the original
lines first) and commit once.

Judge each bullet as an ICD 203 judgment:

- **Sourcing**: file:line at HEAD, a test that pins the behaviour, the
  commit (`git log -S/-G/--grep`), or a cgg run on a fixture. A CHANGELOG
  line is a claim, not evidence.
- **Uncertainty**: confidence (high/moderate/low) plus the estimative
  scale (almost certainly … almost no chance).
- **Evidence vs. assumption**, stated separately.
- **Alternatives**: the likeliest way the item is still open (another
  language, syntax form, front end, the exact case named) and why it was
  ruled out.
- **Threshold**: delete only when complete with high confidence on direct
  evidence; if any clause is still true, narrow the bullet to that clause;
  if evidence is mixed, keep it. "Check whether X" items that were checked
  conclusively are done. Obsolete items are deleted with the reason.

Reviewers run `~/.local/bin/cgg crates -t mermaid --filter … -n 1` on cgg
first to find the code, then read it, then test with fixtures under
`target/scratch/<round>/fx_<X>/`. No corpus scripts; a named repo only
when the bullet names it.

After splicing, read every report's "least sure" list. Re-check any claim
that contradicts something you were told earlier **yourself** (in 0.20.2 a
release-audit agent said Groovy `sql.execute q` was unlabelled; a backlog
reviewer showed it was labelled, and a fixture run confirmed the reviewer).
Override deletions that leave a true clause behind. Update the file's
header paragraph with the audit date and commit, lint, commit, push to
`origin` and `backup`.

## 2. Prioritize

The order is a judgment, not a measurement. Apply three keys in turn:

1. **Language reach**: how much code is written in it. Current tiers —
   T1: Python, JS/TS, Java. T2: C#, Go, C++, C, PHP, Kotlin, Rust. T3:
   Ruby, Swift, Bash, Dart, Scala, SQL, Objective-C, PowerShell, Groovy,
   Lua, Elixir. T4: the rest.
2. **Hit rate**: core resolution (every file, every run) before a popular
   framework's entry points, before a niche framework row.
3. **Feature use**: default graph, then `--dead-code`, then `--externals`
   and SQL labels, then client/server channels, then cgg-taint-trace, then
   framework-coverage bookkeeping (APPS claims, detect-only rows).

Write the result as a `## Priority order (<date>)` section at the top of
BACKLOG.md that names items by their bold lead, in bands P0, P1 and P2,
so the items themselves do not move. An item not named is P2. Corpus
additions and tooling nits go last; items needing the user (e.g. a PR
stack) are noted, not ranked. Replace the section when re-prioritizing.

## 3. Run a work round

### Plan the stages

- Group items into **stages** of 2–8 related items that touch the same
  code. Write `target/scratch/<round>/STATUS.md` with one table row per
  stage (items, state) and a log.
- **Broad changes first and serially**: anything that changes the
  resolver, class hierarchy, rule gating or registrar capture for many
  languages runs alone, and each stage branches from the integration tip
  after the previous one merged. This keeps A/B results unconfounded and
  merges trivial.
- **Then fan out**: language-local typing stages and framework-row stages
  run in parallel (keep under ten agents), each in its own worktree.
- Fold in an adjacent lower-priority item only if it is trivial and on
  the same code path; the agent names it in its report.

### The brief (one file, every agent reads it)

Write `target/scratch/<round>/brief.md`. It must say:

- **Worktree on `/scratch`** (`git worktree add /scratch/cgg-<round>/wt-<stage>
  -b <round>/<stage> integrate/<round>`); big outputs (targets, fixtures,
  graph-ab dirs, binaries) on `/scratch`, small deliverables under
  `/storage/cgg/target/scratch/<round>/`, the shared graph-ab cache left at
  its default. Never `~`, `/`, `/tmp`. Never bare `git stash`.
- **Cached builds for iteration**: `cargo build --profile iter` (no LTO,
  incremental, sccache) for every build and both sides of a graph A/B; never build
  or run a released version of cgg, and never time two builds side by side
  (old timings come only from the cache); never
  `--release` while iterating. Release builds are fresh, in `release.sh`.
- **cgg before and after**: map the code with cgg on cgg before editing;
  after building, run the new cgg over the changed functions (`--filter`,
  `-n 1`/`-n 2`, `--since integrate/<round>`) to see every caller reached
  and choose tests and repos from that.
- **Testing**: focused fixes, focused tests. **Never run the full
  corpus**; never pass `--full-corpus-release-scan`; never run
  `compare-release.py`. Unit tests and fixtures for every form in every
  applicable language, then `graph-ab.py OLD NEW OUT --repos …` over only
  the repos whose source reaches the changed path. A change that truly
  reaches every repo gets per-language representative repos, and the
  agent tells the orchestrator what to watch at release; only the
  orchestrator widens a run, sparingly. Timeouts are bugs, not caps.
- **Codebase rules**: every applicable language (or N/A with a reason);
  no repo-specific names in code; confidence semantics; opt-in flags
  never change the default graph; default-graph changes measured and
  reported; perf runway; no private project names anywhere.
- **Deliverables**: branch pushed to `origin` and `backup`, not merged.
  Agents do **not** edit CHANGELOG.md or BACKLOG.md; they write
  `changelog/<stage>.md` (bullets), `backlog/<stage>.md` (DONE / NARROW
  with replacement text / OPEN per item) and `reports/<stage>.md`.

Each agent prompt is short: stage name, the brief path, the item list
(bold leads, with the one-line gist), the languages and repos likely
involved, and what makes it broad or risky.

### Check-ins: a 30-minute loop

Start a recurring check with `/loop 30m <monitor prompt>` (CronCreate
`*/30 * * * *`, session-only, expires after 30 days). Each tick:

1. Read STATUS.md. For each running stage: commits on its branch
   (`git log integrate/<round>..<round>/<stage>`), process age of its
   cargo/cgg jobs (`ps -eo etime,cmd`), whether its report exists.
2. **Unstick stalls; don't wait them out.** A stalled binary or a stalled
   agent harness must never hold up the round. Signs of a stall: a cgg
   or cargo process far older than its job should take (a cgg run past
   `CGG_REPO_TIMEOUT`, a build past ~20 min, a test binary pinned at one
   CPU with no output), no new commits or files in the worktree for
   ~45 min, or an agent whose transcript has stopped advancing. Then:
   - **Message the agent** (SendMessage to its id) with what you see —
     the process, its age, the last commit — and ask for status and its
     next step. Most stalls are an agent blocked on a hung child.
   - **A hung process you can identify** (a cgg run on one repo, a stuck
     test binary): kill that process by pid, tell the agent it was
     killed and why, and that a cgg hang is a bug to report and skip,
     not retry with a bigger timeout.
   - **No reply by the next tick, or the harness itself is wedged**: stop
     the agent (TaskStop), keep its pushed branch and worktree, and
     relaunch the stage with a fresh agent told to resume from that
     branch, its report draft and what the old agent was stuck on.
   - **Stop any corpus run without `--repos`** at once and tell that
     agent.
   Log every intervention in STATUS.md.
3. For a finished stage: read the report and sample the diff against the
   code; grep the added lines for repo names and private project names;
   merge `--no-ff` into the integration branch in an integration worktree
   on `/scratch`; run tests for touched crates, clippy and fmt; push the
   integration branch to both remotes; update STATUS.md; launch the next
   serial stage, or the whole parallel phase after the last serial one.
4. Print a short table (stage, state, age, commits, blockers).

Completion notifications from agents arrive between ticks; handle them
the same way rather than waiting for the tick. Subagent reports are not
user approval: anything they ask that needs the user goes to the user.

### Finish

When every stage is merged: fold `changelog/*.md` into one CHANGELOG
entry and apply `backlog/*.md` (delete DONE, replace NARROW) and refresh
the Priority section; full `cargo test --workspace`, clippy, fmt,
docs-check, markdownlint, the Python and Node suites; stop the loop
(CronDelete); remove the worktrees. Then the **release candidate** gets
the one full-corpus run, through `scripts/release.sh` (which times only
the new build against the cached baseline). Release as usual from there.
