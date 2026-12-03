# fastgate

fastgate selects checks from Git changes and runs them under a shared machine
queue on Linux. Projects configure their targets in `fastgate.toml`.

The CLI is in active development. Use `fastgate --help` to list commands.
Use `fastgate plan` to see which targets would run.
Use `fastgate gate` to run lint and typecheck under one edit-lane grant, then
test and check under one suite-lane grant. The default checks uncommitted changes.
Pass `--delta <ref>` to
check changes since a Git merge base, or `--all` for all default and affected
targets. A failed rung stops the ladder. A rung that could not run leaves the
ladder incomplete and allows later checks to run. Use `--no-cache` (alias
`--rerun`) to bypass lint, typecheck and test verdict reuse, or `--json` for
the result of each rung.

Set `gate-check = ["./scripts/check-project"]` at the top level of
`fastgate.toml` to add repository-specific checks to the final rung. Fastgate
runs the command from the project root in the suite lease, after its own
configuration checks pass, even when no changes select earlier rungs. The
command receives `FASTGATE_GATE_MODE` and `FASTGATE_GATE_BASE`. The base is
the resolved commit for `changed` or `delta` and is empty for `all`.
Exit 0 passes, 3 reports that the check could not run, and other nonzero
statuses fail the check (130 reports interruption). Each gate runs the hook
fresh. The check rung names the full redacted log. On failure, its diagnostic
shows the start and end of long output and counts the omitted bytes.

Changed and delta gates require native lint and typecheck coverage for
changed source that still exists. A file with no verified check makes the
rung exit 3 and is named in the report. To exempt deliberately unchecked
files, declare a project-relative glob, the affected rungs, and a reason:

```toml
[[gate-coverage-exempt]]
paths = ["docs/examples/**/*.ts"]
rungs = ["lint", "typecheck"]
reason = "The documentation build checks these examples."
```

## Languages and tools

- Rust targets use fastgate's runner by default and can also use `cargo test`.
- A command target runs the project's test command and checks its exit code or JUnit report. Go and C/C++ use this route.
- `fastgate lint` runs Oxlint and Ruff for lint and Oxfmt for format checks. `fastgate typecheck` runs tsc, mypy and ty. Python projects opt in to ty with `runner = "ty"` and an exact `version` (for example, `"1.0.0"`). Use `root` and `paths` for the Python sources, `reads` or `follows` for Git selection, and `ty.toml` or `[tool.ty]` in `pyproject.toml` for native options.
- This repository's `ctl gate lint` runs rustfmt and Clippy. Its typecheck rung runs `cargo check`.
- `fastgate lint-tests` checks test code in Rust, Python, TypeScript and JavaScript.

## Features

- Several targets can share a preparation step. Parallel jobs can share
  declared prepare outputs after `fastgate audit --prepare` verifies the producer.
- Command targets can request a CPU width with `threads`. The grant sets
  the tool defaults.
- Runs report a verdict and the next action when available.
  `fastgate run --events` streams JSON Lines with the first reported failure
  and final summary when available. `fastgate why TARGET` explains selection.
  Add `--run ID` to read the evidence retained for a run.
- Fastgate names a job's own hard memory cap when it verifies a cap hit.
  This includes kills that also take down the launcher.
- Queue recovery releases abandoned charges when it can prove the work retired or the launch could never start.

## Prerequisites

- `mise trust` — once per clone: mise reads no `.mise.toml` with an `[env]` block until it is trusted, and the trust covers the worktree slots
- `mise install` — installs every toolchain pinned in `.mise.toml`
- `ctl setup` — creates `.env` from `.env.template`, creates the configured data/log/backup directories, installs and activates tools, fetches the Cargo dependencies
- `ctl setup env` — only `.env` and the storage directories under `BASE_DIR`; installs nothing

## Quick start with ctl

- `ctl worktree create <name>` — puts branch `<name>` in a warm slot, `.worktrees/slot-<n>`, and prints that path; work there
- `ctl test fastgate` — the program's test suite
- `ctl gate` — the ladder over what the uncommitted changes reach (`--delta <base>` once work is committed); green here is the only definition of green
- `ctl merge <branch>` — land a branch: set the version, run one gate on the merged tree, fast-forward the default branch
- `ctl worktree remove <name>` — frees the slot once the branch is merged

## Commands

| Verb | Does |
|---|---|
| `ctl test [app…]` · `ctl gate [static\|dynamic] [--changed\|--delta <base>\|--all] [--dry-run] [-q]` | suites, or the ladder over what changed, or half of it |
| `ctl setup` · `ctl setup env` · `ctl check` · `ctl status` | create env files and deps · only `.env` and storage dirs · the repo contract · the doctor |
| `ctl worktree create\|list\|remove\|trim` | named worktrees in `.worktrees/` on a pool of warm slots |
| `ctl merge <branch>` · `ctl release status` | land a branch · what the release workflows would publish |

`ctl --help` is the full list and is always current; this table is a summary.

## Manual, without ctl

See the [program README](apps/fastgate/README.md) for the Cargo build and test commands.

Rust targets use fastgate's runner by default on native Linux. It retires each test's cgroup before reporting the result. The cases share the enclosing target's resource limits. After the leak grace, a live descendant holding the test's output follows the `leak-timeout.result` setting. A live descendant without an output pipe fails the case. Set `[defaults] rust-runner = "nextest"` to use external cargo-nextest or `"cargo-test"` to use Cargo's harness. Fastgate can fall back to external nextest when it confirms a startup refusal before any case executes. See the upstream credits in [NOTICE](vendor/nextest/NOTICE).

Native Rust test runs using Cargo 1.100's host debug layout can seed missing dependency units from an idle Git worktree with the same Cargo lockfile and compiler. Cargo still checks each unit's profile, features and other build inputs. Run with `--why` to see the donor and file counts, or set `FASTGATE_SEED_BUILDS=0` to disable seeding.

## CTL requirements

Host process supervision requires Linux or WSL, Bash, `/proc`, util-linux (`setsid`, `flock`, `taskset`) and GNU coreutils, and `jq`. `ctl gate` caps its memory with `systemd-run --user` when it is available, and `ctl worktree` needs git 2.38 or later. `ctl setup` activates declared mise tools before dependency commands.

`DATA_DIR`, `LOGS_DIR` and `BACKUP_DIR` derive from `BASE_DIR` in `.env`: `.` keeps them in the repo, and an absolute path moves all three.

## Stack

| Area | Pick |
|---|---|
| Language | Rust 1.100.1 (clippy, rustfmt) |
| Argument parser | clap 4.6.10 |
| Test runner | fastgate's runner, with cargo-nextest 0.9.152 for the external route |
| Dev | mise · jq 1.8.2 |

## Documentation

`fastgate help` describes the commands. `fastgate schema` lists the available JSON schemas. The maintainer's local `docs/` tracker holds the plans and reviews.

### Command CPU width

Set a command target's `threads` to a positive integer to request that many
CPUs. The queue applies the machine reserve and project and checkout caps.
Without `threads`, a lone or serial run still takes the available share,
and each command in a parallel graph requests one CPU. This Web Workspace
target requests three CPUs.

```toml
[target.web-workspace]
runner = "command"
command = ["./ctl", "test", "web-workspace"]
threads = 3
```

The queue supplies `FASTGATE_LEASE_THREADS` from the verified lease. Set
`threads` to limit the value this command sees even when a serial or nested
run shares a wider lease. The queue supplies the same width to
`CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS`, `RUST_TEST_THREADS`,
`CMAKE_BUILD_PARALLEL_LEVEL` and `CTEST_PARALLEL_LEVEL` unless the target
sets a value explicitly. Targets and prepare steps reserve environment names
beginning with `FASTGATE_LEASE` for the queue. A nested run refuses a command
that needs more CPUs than its enclosing lease holds. The command can size its own workers
with `bun test --isolate --parallel="$FASTGATE_LEASE_THREADS"`. With a
strict target environment, list the variable in `audit.environment`.
A command with its own job starts with the standard cold memory request. Recent
passing runs at the same width and tool-width settings can raise that request
within the existing admission caps. Shared serial and enclosing leases keep
their own memory budgets.

### Cache and run retention

When fastgate manages Cargo's placement, Rust results reuse keeps the build
directory under the checkout's ignored `target/`. Inspect its disk use with
`fastgate status --machine --disk`. The locked Cargo sweep includes its idle
incremental state. Run `fastgate builds sweep --worktrees` for a preview, and
add `--apply` to remove the identified state.

`fastgate cache status` lists pass bytes in `results/` and `tree/` against their
shared 512 MiB project cap. It also lists trace and run bytes and gives the reason
and time of each target or warm tool disable. Add `--json` for a structured
report. After investigating a mismatch, run
`fastgate cache enable NAME` from the project, or pass `--project ID`.
Use `target:NAME`, `tool:NAME` or the exact selector from status when needed.
Enabling a target in an existing tree store also gives its recipes new cache keys.
An older target marker may show only its hash.

`fastgate cache prune` previews retention. Add `--apply` to merge tree segments,
retire stale seals and remove expired artifacts. By default it covers every
project in the home. A foreground gate with reuse enabled gives maintenance a
75 ms budget for its project after running fresh work, at most once an hour.
Run `cache prune --apply` for a full sweep. Pruning keeps refusal and disable
markers and skips active run folders.
The prune report shows how many bytes remain above the shared pass cap after retention.

Set the run, results and trace retention limits in `fastgate.toml` in the
fastgate home. These are the defaults.

```toml
[cache]
keep-days = 30
max-pass-bytes = 536870912
max-trace-bytes = 67108864
```

The two byte caps apply per project and remove the oldest entries first.
A zero-byte cap drops the entries in that category. Run retention covers
the run folders and logs kept in the home. Logs placed at a custom path
follow that path's own retention.

### Command result cache configuration

Result reuse is on by default for a target with `cache-inputs = "declared"`;
`fastgate run --no-cache` turns it off. A target without declared inputs is
traced, and so reused, only with `--cache` or
`project.deterministic-apart-from-traced-inputs = true`, because a program that
uses ptrace, such as a leak checker, fails or hangs under the trace. A single
command target with a statically linked x86-64 Linux executable in the checkout
can also run with a strict environment. Enable it with
`project.deterministic-apart-from-traced-inputs = true` and a positive
`project.result-cache-clock-ttl`. Set `strict = true` and an explicit
`environment` list under `[target.<name>.audit]`. The command then receives
its `[target.<name>.env]` values plus only the named inherited variables.
The same environment applies when running with `--no-cache`, when a saved
pass cannot be reused, and during sealed recording. Generated values such
as `FASTGATE_RUN_DIR` are supplied only when named. A command that requests
a per-run value cannot reuse a saved pass.

#### Retry-aware JUnit reports

For a command target with `junit = true`, every passing case must report
zero retries before fastgate can reuse the target's result. A report that
omits retry counts still supplies the run verdict and the target runs again
next time. A case that passes after a retry fails the run as flaky.

Use a reporter that writes a `fastgate.retries` property on each testcase.
Its value is the number of retries that ran, including zero for a
first-attempt pass. Fastgate also recognizes the `flakyFailure`,
`flakyError`, `rerunFailure` and `rerunError` elements for retried cases.
If pytest supplies invalid retry metadata, fastgate fails the case as
flaky and reports that the count is unknown.

- For pytest, put [fastgate_pytest_retries.py](apps/fastgate/reporters/fastgate_pytest_retries.py)
  where Python can import it. Pass `-p fastgate_pytest_retries --junitxml={junit}`
  to `python -m pytest` in the target's command. The adapter supports
  pytest-rerunfailures 16.7. If another plugin or conftest controls retries,
  the report omits retry counts and fastgate runs the target again.
- For Vitest 5.1, copy [vitest-retries.mjs](apps/fastgate/reporters/vitest-retries.mjs)
  into the project. Pass `--reporter=./vitest-retries.mjs` to `vitest run`.
  It writes only when `FASTGATE_JUNIT` supplies a path.

Fastgate's runner and external nextest run with retries disabled. For command
targets without JUnit, fastgate uses the whole command's exit status.

To run the live reporter fixtures, set `FG_RETRY_PYTHON` to the Python
environment with pytest 9.2.0, pytest-rerunfailures 16.7 and pytest-xdist
3.8.0. Set `FG_RETRY_VITEST_MODULES` to the `node_modules` directory of a
Vitest 5.1.2 npm install with its lockfile and put Node on PATH.

```sh
./ctl gate-queue run -- cargo test --manifest-path apps/fastgate/Cargo.toml \
  -p fastgate --test integration results_cache::retries::native -- --ignored
```

`./ctl test fastgate` uses the active queue pin's fastgate to run this checkout's tests, including doctests. With no compatible active pin, it prints the reason and runs `cargo test`.

For fastgate's own CTL suite, `TEST_RESULTS_CACHE=1 ./ctl test fastgate`
uses the pinned Cargo results cache on branch runs with a compatible queue
pin. On a cache miss, the adapter uses recent hit rates and wall times to
decide whether to trace each binary. It retries tracing after five bypasses.
When it bypasses tracing, it prints the binary and the reason. Set
`FASTGATE_CTL_CACHE_JSON=1` to also emit these decisions as JSON lines on
stderr alongside the test output.

### Declared test inputs

For targets with `cache-inputs = "declared"`, fastgate uses Git's ignore rules
when walking `reads` and owner globs. Tracked files and literal inputs still
count. List ignored fixture paths or globs in `[cache] include-ignored` to bring
them back for the project. A target's `include-ignored` adds to that list.
Use `git-ignore = false` under `[cache]` or on a target to turn off Git-wide
pruning. The older `cache.default-excludes` list applies only with Git-wide
pruning off. `cache.exclude` adds your own ignored directory names to skip.
The inventory combines the inputs of covered targets using each target's own
settings. If an ignored working directory cannot be verified, fastgate runs
the test without reusing a pass.

`fastgate check` lists skipped files and directory boundaries that reach a
declared glob, including directories with only a partial include. Managed
dependency stores use their lockfiles and verified
links. A link to a workspace package adds that package's files under the
same Git-ignore policy. `fastgate check` also lists skipped paths there.
An unignored private entry in a linked workspace or a walk into a nested Git
repository makes the proof incomplete. The cache records the raw text of a
dependency link. A dangling link can count as an input when its whole chain
stays in the store and the directories consulted for its missing destination
stay stable during the run.
Traced results record what a test actually read.

### Typecheck results

Set `cache-inputs = "declared"` on a native typecheck unit once
its selection accounts for all of its checkout inputs. Use `reads` and `follows`
to include shared source, config and lockfiles. Keep installed tools and
dependencies in sync with those files. If the unit reads generated or external
inputs that its rules and environment cannot identify, leave caching off.

Passing units with zero findings can be reused in worktrees of the same project.
For separate clones, set the same explicit `[project] id`. The command rechecks
input content and the installed tool version. The JSON `cache` array explains
the reuse decision. A sample runs the checker again and disables that unit's cache if its
verdict disagrees. Use `--no-cache` to run every selected unit fresh.

Lint and formatter units always run fresh.

Units run one at a time. Fastgate dispatches units with recorded timing history
in descending p95 order. Units without history keep their places in the
selection order.

### Warm tools

`fastgate run --verify-warm-tools TARGET` compares a direct Gradle command or a
single-file `python -I -m pytest` command with a warm execution.
`fastgate typecheck --json --verify-warm-tools TARGET` compares one whole mypy
unit with dmypy from the same Python installation.
Pytest preloads itself. A target can also set `FASTGATE_PYTEST_PRELOAD` to a
space-separated list of installed modules it uses.

Comparison mode runs the ordinary check first and uses its verdict. The queue
funds a separate systemd scope for each active tool and project. Idle scopes
expire after 45 seconds and appear as `warm-gradle`, `warm-pytest` or
`warm-dmypy` in machine status and the live view.

Use `--use-warm-tools` in place of `--verify-warm-tools` to let a passing
warm check supply the verdict. The target needs `cache-inputs = "declared"`
with complete input selection rules. After three cold and warm passes on the
same input evidence in one live scope, later runs can take the warm pass.
Warm passes apply to whole commands without a case budget and to eligible
mypy units outside an enclosing queue lease. For mypy, fastgate also verifies
the native input receipt from the cold check and declines units with plugins
it cannot track.

One percent of qualified runs repeat the cold check and use its verdict.
`FASTGATE_CACHE_SAMPLE_BPS` can raise that rate, including to `10000` to
sample every run. Scope expiry, changed inputs, failed warm checks and missing
evidence use the cold path. A completed disagreement disables the warm tool
for that project. The JSON `warm_tool` field reports comparison counts and
warm verdicts. Warm verdicts are excluded from the ordinary results cache.

## Lock files

`apps/fastgate/Cargo.lock` is committed, because the program is a binary and its builds must be repeatable.

## Layout

```
apps/      fastgate/  the program and its Cargo workspace
scripts/   ctl workers
data/      DATA_DIR: runtime data. gitignored
logs/      LOGS_DIR: logs, process records, backups. gitignored
.env.template   the grouped env contract (committed); ctl setup creates the ignored root .env
```

## Architecture

The Rust workspace builds one command-line program. It keeps its state locally in `~/.fastgate` by default, using an embedded SQLite database.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
