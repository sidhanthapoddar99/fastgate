# fastgate (the program)

The `fastgate` command-line program: one Cargo workspace, one crate per job.

| Crate | Package | Job |
|---|---|---|
| `crates/interface/cli` | `fastgate` | the binary: commands, help, JSON output, exit codes |
| `crates/shared/diag` | `fastgate-diag` | diagnostic codes, tool findings and SARIF |
| `crates/project/workspace` | `fastgate-workspace` | config, project discovery, Git facts and selection |
| `crates/data/store` | `fastgate-store` | home layout, version, project IDs, case keys, run logs and the checkout lock |
| `crates/data/analytics` | `fastgate-analytics` | the SQLite store, timing history, home status and project insights |
| `crates/engine/exec` | `fastgate-exec` | process launch, supervision, capture and retirement, and the isolation backends that hold a run's tree on each platform: systemd slices and process groups on Linux, Job Objects on Windows, sessions on macOS |
| `crates/engine/cache` | `fastgate-cache` | declared inputs and retained verdict records |
| `crates/engine/schedule` | `fastgate-schedule` | the pure scheduling rules: queue records, budgets, requests and the admission plan |
| `crates/engine/queue` | `fastgate-queue` | shared resource admission and lease lifecycle |
| `crates/engine/run` | `fastgate-run` | builds, test runs and verdicts, the width split of a lease, the run's verdict-cache bridge, and the `Language` and `Builds` hooks a language crate fills |
| `crates/checks/lint` | `fastgate-lint` | lint, format and typecheck invocation: the engine, the Python and JavaScript tools in its `tools` module (each tool's command line, exit table, version reader, configs and report reader), and the `Language` hook a language crate fills for its own tools |
| `crates/lang/rust` | `fastgate-lang-rust` | Rust and Cargo: the crate graph a change reaches, the one `cargo metadata` reader, the libtest runner, Cargo output placement, Clippy and rustfmt, and the pinned toolchain |
| `crates/lang/go` | `fastgate-lang-go` | Go: the `go test` runner, its build cache and its trimpath choice |
| `crates/checks/slop` | `fastgate-slop` | `fastgate drift`'s test-weakening and fix-churn checks, and the code-health analyzer trait |
| `crates/services/db` | `fastgate-db` | test PostgreSQL sessions and borrower cleanup |
| `crates/data/status` | `fastgate-status` | the machine status document and readers |
| `crates/interface/tui` | `fastgate-tui` | terminal status and run progress |
| `crates/engine/remote` | `fastgate-remote` | placeholder, no code: queued work on other hosts |
| `crates/interface/hooks` | `fastgate-hooks` | placeholder, no code: agent edit hooks, Git hooks and watch mode |
| `crates/interface/ci` | `fastgate-ci` | placeholder, no code: CI annotations, SARIF upload and the cache between CI runs |
| `crates/checks/review` | `fastgate-review` | placeholder, no code: model-based review checks |

## Run it on the host

From this folder, with the toolchain that this folder's `rust-toolchain.toml` pins (Rust 1.100.1 with clippy and rustfmt):

```sh
cargo run -p fastgate -- --version
cargo build --release          # target/release/fastgate
```

## Test it

From the repository root, run `./ctl test fastgate` for the workspace's unit
tests, integration tests, and doctests. The same Cargo worker runs in the
gate. Use `./ctl gate lint` for rustfmt and Clippy, and `./ctl gate
typecheck` for `cargo check`.

## How it behaves

The details behind each feature in the [root README](../../README.md).

### Selection and the gate

fastgate selects checks from Git changes and runs them under a shared machine
queue. Projects configure their targets in `fastgate.toml`.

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

### Languages and tools

- Rust targets build with Cargo and run cases through fastgate's built-in runner.
- A command target runs the project's test command and checks its exit code or JUnit report. Go and C/C++ use this route.
- `fastgate lint` runs Oxlint and Ruff for lint and Oxfmt for format checks. `fastgate typecheck` runs tsc, mypy and ty. Python projects opt in to ty with `runner = "ty"` and an exact `version` (for example, `"1.0.0"`). Use `root` and `paths` for the Python sources, `reads` or `follows` for Git selection, and `ty.toml` or `[tool.ty]` in `pyproject.toml` for native options.

### Runs and the queue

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

### The built-in Rust runner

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

### Platform capabilities

Every platform runs one execution model. The queue starts each run through
`fastgate __launch`, which holds the command until admission authorizes it and
then supervises its whole tree. Exec's isolation layer is the only code that
knows how a platform holds that tree, through a closed set of backends:

- Linux: a systemd slice through the user manager, or a process group that
  fastgate subreaps.
- Windows: `job`, a run Job Object its launcher holds, which caps the run's
  committed memory and accounts for every process in it.
- macOS: `darwin`, a session its launcher leads, with process groups inside. It
  reports `memory cap: advisory`: it samples each member's footprint and stops
  work that exceeds the declared limit. An observed session escape leaves
  retirement unknown and keeps the lease.

A run's guard is refused only where the host's backend reports that it cannot
hold the memory cap the run needs. The run engine and the whole CLI take one
path on every platform: a target, a case, a capture and an interrupt all go
through exec's producer home, which places, ends and retires a process the way
its backend can prove. `ctl check` fails a platform fork there. The one fork
left is the `fastgate db` refusal off Linux, listed with its reason in
`scripts/config/platform-forks.txt`.

The macOS and Windows backends are cross-checked from Linux. Native runtime
verification remains open. On those platforms, `fastgate db` and
`fastgate wrap-db` exit 3 with the unavailable broker capabilities. The Linux
broker supports the DB commands. Default binary builds bundle SQLite on each
platform.

### Drift

`fastgate drift` checks tracked changes against `HEAD` by default. Use
`--base main` to compare with a merge base. It flags added test exclusions
and relaxed integer bounds with matching units. It also flags folders
touched by five or more fix or revert commits in the last 24 hours when
those commits did not reduce the net text line count. Use `--json` for
structured diagnostics. `[beta.intelligence]` is a separate opt-in
extension setting for future read-only analyzers.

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

Inspect build disk use with `fastgate status --machine --disk`.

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

- For pytest, put [fastgate_pytest_retries.py](reporters/fastgate_pytest_retries.py)
  where Python can import it. Pass `-p fastgate_pytest_retries --junitxml={junit}`
  to `python -m pytest` in the target's command. The adapter supports
  pytest-rerunfailures 16.7. If another plugin or conftest controls retries,
  the report omits retry counts.
- For Vitest 5.1, copy [vitest-retries.mjs](reporters/vitest-retries.mjs)
  into the project. Pass `--reporter=./vitest-retries.mjs` to `vitest run`.
  It writes only when `FASTGATE_JUNIT` supplies a path.

Fastgate runs each Rust case once. For command
targets without JUnit, fastgate uses the whole command's exit status.

To run the live reporter fixtures, set `FG_RETRY_PYTHON` to the Python
environment with pytest 9.2.0, pytest-rerunfailures 16.7 and pytest-xdist
3.8.0. Set `FG_RETRY_VITEST_MODULES` to the `node_modules` directory of a
Vitest 5.1.2 npm install with its lockfile and put Node on PATH.

```sh
../../scripts/common/memory-scope.sh -- cargo test --locked \
  -p fastgate --test integration runners::retry_reporters -- --ignored
```

### Lock files

`Cargo.lock` is committed, because the program is a binary and its builds must be repeatable.

## Stack additions

The root `AGENTS.md` lists the stack. These are the crates added beyond that list, each with its reason. Every one is declared once in `[workspace.dependencies]`.

sha1 0.11.0, for Git blob identities. Ordinary file keys also use SHA-256 to bind the working bytes. The binary uses clap for argument parsing. The built-in Rust runner drives Cargo and libtest directly. Crates added with the command line and the home, each declared once in `[workspace.dependencies]`: serde_json, for every `--json` document; strsim, for the closest name to a typo; rusqlite for the home's store, with SQLite bundled by the default build on every platform; sha2, for derived project IDs; tempfile, for atomic writes in the home's own folders; libc, for opening `VERSION`, rustix in `fastgate-store`, which opens the checkout lock without following a link, and in `fastgate-run` a runner's report, without following a link or blocking on a pipe; jsonschema, a test-only dependency that checks each document against its schema. Crates added with the config: toml and jsonc-parser, because every error must name its line and column; globset, so includes and rules match paths the same way; schemars, so the committed schemas cannot drift from the types, behind `fastgate-workspace`'s `schema` feature, which only the CLI turns on, so the other crates and the cross checks build without it; regex, test-only, which checks the duration and name patterns against their checks. Crates added with the runners: quick-xml 0.42.0, which reads the JUnit report a runner writes; toml in `fastgate-lang-rust`, which reads the Cargo manifests that find the workspace root, for `check` and before each `run`; nix 0.32.0 with only its `event`, `fs`, `process`, `resource`, `signal` and `user` features, which opens a target's folder and the files a child wrote in it without following a link, makes fastgate a child subreaper and reaps its targets, reads the kernel's waited-child write charge, and on macOS finds the account's home in the password database; rustix 1.1.6 with its process API, which signals descendants through pidfds so a reused process ID cannot hit other work; signal-hook 0.3.18, which catches SIGINT, SIGTERM and SIGHUP on a thread, so a stopped run kills its processes and exits 130. The queue also uses rustix to open queue files and folders, wait on a process, and signal it through a pidfd. It uses signal-hook's flag API so the launcher can end the run's tree on cancellation. `fastgate-lang-rust` also uses the existing sha2 dependency to isolate each RAM Cargo namespace by its workspace and original output path. Crates added with the lint units: toml and jsonc-parser in `fastgate-lint` too, to follow config inheritance during checks, and rustix 1.1.6 to apply Linux CPU grants through safe system-call bindings. The findings module in `fastgate-diag` takes serde_json for its documents and jsonschema to test SARIF against its schema. Clippy coverage uses the workspace’s existing `syn` parser to follow Rust module declarations and corroborates them with Cargo compiler dep-info. Modules behind unknown configuration, macros, block-local declarations, or unreadable and unparseable sources earn no coverage. Crates added with the live view: ratatui 0.30.2 without its default features, with `crossterm_0_29` and `layout-cache`, in `fastgate-tui` only, because it draws tables, bars and sparklines on any terminal and its test backend lets the screens be compared as text; toml_edit 0.25.21 in `fastgate-tui`, because saving the theme must keep every comment and key a person wrote in `tui.toml`; the run view adds no crate, because it draws with ratatui's styled lines and crossterm's cursor and clear commands; rustix's `termios` feature, which tells whether bare `fastgate` is the terminal's foreground job, and its `pty` feature for the CLI's tests only, which give that check a real terminal. `fastgate-exec` takes toml for one test only, which reads every crate's manifest and checks that its tests turn the scratch guard on.

On Linux, `fastgate-exec` uses systemd command-line tools for bounded unit operations. The native case supervisors use libproc for process-group membership on macOS and firehazard for Job Object operations on Windows. `fastgate-base` names a process by its ID and birth on every platform: it reads the birth from libproc on macOS and from winsafe's `GetProcessTimes` on Windows, reads the Windows boot counter through winsafe's `advapi` registry calls and the macOS boot session UUID through the `sysctl` crate's safe `kern.bootsessionuuid` read (nix and rustix have no `sysctlbyname`), so a record names the boot it was written on, and waits for a macOS process to exit through nix's `event` feature, a safe kqueue with a `NOTE_EXIT` filter, which no other binding in the workspace offers without `unsafe`.
