# fastgate

fastgate selects checks from Git changes and runs them under a shared machine
queue. Projects configure their targets in `fastgate.toml`.

The CLI is in active development. Use `fastgate --help` to list commands.
Use `fastgate plan` to see which targets would run.
Use `fastgate gate` to run lint, typecheck, test and check in order under one
machine lease. The default checks uncommitted changes.
Pass `--delta <ref>` to
check changes since a Git merge base, or `--all` for all default and affected
targets. A failed rung stops the ladder. A rung that could not run leaves the
ladder incomplete and allows later checks to run. Selected checks run fresh.
Use `--json` for the result of each rung.

Changed and delta gates require verified lint and typecheck coverage for
changed source that still exists. The rung exits 3 and names any uncovered file.

## Languages and tools

- Rust targets build with Cargo and run cases through fastgate's built-in runner.
- A command target runs the project's test command and checks its exit code or JUnit report. Go and C/C++ use this route.
- `fastgate lint` runs Oxlint and Ruff for lint and Oxfmt for format checks. `fastgate typecheck` runs tsc, mypy and ty. Python projects opt in to ty with `runner = "ty"` and an exact `version` (for example, `"1.0.0"`). Use `root` and `paths` for the Python sources, `reads` or `follows` for Git selection, and `ty.toml` or `[tool.ty]` in `pyproject.toml` for native options.
- This repository's `ctl gate lint` runs rustfmt and Clippy. Its typecheck rung runs `cargo check`.

## Features

- Several targets can share a preparation step.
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
- `ctl setup` — creates `.env` from `.env.template`, creates the configured data/log/backup directories, installs the pinned tools, fetches the Cargo dependencies
- `ctl setup env` — only `.env` and the storage directories under `BASE_DIR`; installs nothing

## Quick start with ctl

- `ctl worktree create <name>` — puts branch `<name>` in a warm slot, `.worktrees/slot-<n>`, and prints that path; work there
- `ctl test fastgate` — the workspace’s unit tests, integration tests, and doctests via Cargo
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

The built-in Rust runner uses Cargo to build test executables and libtest to list
their cases. A parallel pool starts a separate process group per case inside
the target's allocation. A Linux subreaper retires descendants that leave
the group. The runner applies the case timeout and records the result after cleanup. Cases that failed on their last run start
first, followed by cases with the longest recorded p95 passing times. Configure `case-wrap = ["fastgate", "wrap-db"]`
on a Rust target to run its native cases inside a database session.

For a completed native Rust case, fastgate reads a verdict from libtest's
deprecated `--logfile` flag. This file carries the case outcome separately
from subprocess output. A harness that rejects the flag or exits without a
verdict leaves the case could-not-run. The flag can be replaced when libtest
offers a separate stable verdict channel.

Changed selections use Cargo metadata. A leaf edit can build one package, an
integration-test edit can build one named harness, and a shared crate edit can
build its dependent packages. Changes to manifests or an uncertain mapping keep
the configured selection. Default Rust runs also invoke Cargo once per selected
doctest package. Use a single-token `--filter` for a doctest name fragment.

For compile-only WASM work, use a command target that passes
`--target wasm32-unknown-unknown` to Cargo. Cargo writes that build below its
target triple, so the native profile retains its own artifacts.

Cargo dependency units now build in the selected worktree. Remove any
`FASTGATE_SEED_BUILDS` setting when upgrading.

## Platform capabilities

Linux uses its systemd and process-tree proofs where available. macOS uses
process groups and reports `memory cap: advisory`. It samples process RSS and
tries to stop work that exceeds the declared limit. An observed session escape
leaves retirement unknown and keeps the lease. Windows uses Job Objects for
aggregate memory caps and process-tree accounting.

The macOS and Windows backends are cross-checked from Linux. Native runtime
verification remains open. On those platforms, `fastgate db` and
`fastgate wrap-db` exit 3 with the unavailable broker capabilities. The Linux
broker supports the DB commands. Default binary builds bundle SQLite on each
platform.

## CTL requirements

The repository's `ctl` scripts run on Linux or WSL and use Bash, `/proc`, util-linux (`setsid`, `flock`, `taskset`), GNU coreutils, and `jq`. `ctl gate` caps its memory with `systemd-run --user` when it is available, and `ctl worktree` needs git 2.38 or later. `ctl setup` puts the declared mise tools on PATH before dependency commands.

`DATA_DIR`, `LOGS_DIR` and `BACKUP_DIR` derive from `BASE_DIR` in `.env`: `.` keeps them in the repo, and an absolute path moves all three.

## Stack

| Area | Pick |
|---|---|
| Language | Rust 1.100.1 (clippy, rustfmt) |
| Argument parser | clap 4.6.10 |
| Test runner | fastgate's built-in per-case Rust runner |
| Dev | mise · jq 1.8.2 |

## Documentation

`fastgate drift` checks tracked changes against `HEAD` by default. Use
`--base main` to compare with a merge base. It flags added test exclusions
and relaxed integer bounds with matching units. It also flags folders
touched by five or more fix or revert commits in the last 24 hours when
those commits did not reduce the net text line count. Use `--json` for
structured diagnostics. `[beta.intelligence]` is a separate opt-in
extension setting for future read-only analyzers.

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
`CARGO_BUILD_JOBS`, `RUST_TEST_THREADS`,
`CMAKE_BUILD_PARALLEL_LEVEL` and `CTEST_PARALLEL_LEVEL` unless the target
sets a value explicitly. Targets and prepare steps reserve environment names
beginning with `FASTGATE_LEASE` for the queue. A nested run refuses a command
that needs more CPUs than its enclosing lease holds. The command can size its own workers
with `bun test --isolate --parallel="$FASTGATE_LEASE_THREADS"`.
A command with its own job starts with the standard cold memory request. Recent
passing runs at the same width and tool-width settings can raise that request
within the existing admission caps. Shared serial and enclosing leases keep
their own memory budgets.

### Disk reserve and temporary files

Set `[reserve] disk-floor` in the fastgate home's `fastgate.toml` to a
byte amount or percentage. The default is `5%`. Before starting work,
fastgate checks the filesystems that hold the checkout, its known outputs,
and fastgate's files. If free space is still below the floor after any
configured reclamation, the run exits 3 and names the blocked filesystem.

On Linux, set `FASTGATE_TMPFS_DIR` to an absolute path to an existing
private or sticky directory on tmpfs. Fastgate uses it for the lease's
`TMPDIR` and to stage target and preparation logs. It charges this space
to the same run grant and publishes the bounded logs under
`FASTGATE_HOME/logs` as work finishes. The coordinator's progress log
continues to stream to the home. Fastgate makes no mounts.

### Run write cap

Use `fastgate run --write-cap 1073741824` to stop a Linux run after its
observed writes exceed 1 GiB. The cap covers the selection under a single run
lease. A cap of zero stops the run on the first observed write charge.
A run reports `enforced` when it verifies delegated I/O accounting and a
readable `io.stat` counter, or `sampled` when it uses `/proc` I/O counters from its
verified process tree. Both counters are polled, so writes can exceed the cap
between readings. Process sampling can miss short-lived descendants that
leave no waited-child charge. The cgroup counter follows kernel block I/O
accounting, so delayed writeback may appear after the last reading.

Exceeding the cap, requesting a cap on a platform other than Linux, or running
without an available counter gives exit 3.

### Cache and run retention

Inspect build disk use with `fastgate status --machine --disk`. Run
`fastgate builds sweep --worktrees` to preview idle Cargo incremental cleanup.
Add `--apply` to remove the identified state.

`fastgate cache status` reports retained ordinary results, history and run
artifacts. `fastgate cache prune` previews retention and `--apply` performs
it. Pruning skips active runs and keeps refusal records.

Set the retention limits in `fastgate.toml` in the
fastgate home. These are the defaults.

```toml
[cache]
keep-days = 30
max-pass-bytes = 536870912
max-trace-bytes = 67108864
```

The two cache byte caps apply per project and remove the oldest entries
first. A zero-byte cap drops the entries in that category.

New execution logs and reports live under `FASTGATE_HOME/logs`, which
defaults to `~/.fastgate/logs`. `fastgate run --log` and `[log].dir` must
point into that directory. Each text log is capped at 4 MiB. When all log
writers are idle, fastgate removes logs older than 30 days and removes
the oldest files until the directory has at most 256 MiB of logs and
reports. Existing saved run history remains readable.

### Retry-aware JUnit reports

For a command target with `junit = true`, fastgate fails the run as flaky
if a case passes after a retry. A report that omits retry counts can still
supply a verdict for the current run.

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
  the report omits retry counts.
- For Vitest 5.1, copy [vitest-retries.mjs](apps/fastgate/reporters/vitest-retries.mjs)
  into the project. Pass `--reporter=./vitest-retries.mjs` to `vitest run`.
  It writes only when `FASTGATE_JUNIT` supplies a path.

Fastgate runs each Rust case once. For command
targets without JUnit, fastgate uses the whole command's exit status.

To run the live reporter fixtures, set `FG_RETRY_PYTHON` to the Python
environment with pytest 9.2.0, pytest-rerunfailures 16.7 and pytest-xdist
3.8.0. Set `FG_RETRY_VITEST_MODULES` to the `node_modules` directory of a
Vitest 5.1.2 npm install with its lockfile and put Node on PATH.

```sh
cd apps/fastgate
../../scripts/common/memory-scope.sh -- cargo test --locked \
  -p fastgate --test integration runners::retry_reporters -- --ignored
```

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
