# The commands that check a change

Every command here reads `fastgate.toml` from the current folder upward, takes `--config <path>` to read another file, and takes `--json` for one document on stdout. `fastgate <command> --help` lists the exact flags and exit codes of the installed version.

## Which changes each command sees

The commands do not share one default, so name the change set every time:

| Command | With no selection flag | Branch work since `main` |
|---|---|---|
| `fastgate plan` | the full run: every default target | `--changed main` |
| `fastgate run` | the full run: every default target | `--changed main` (alias `--delta`) |
| `fastgate gate` | the uncommitted changes against `HEAD` (`--changed`) | `--delta main`, or `--delta-git main` with no reuse; `--git <worktree>` gates another worktree |
| `fastgate lint` | the changes since `HEAD`, staged and unstaged | `--changed main` |
| `fastgate typecheck` | the changes since `HEAD`, staged and unstaged | `--changed main` |

`--changed <ref>` on `plan`, `run`, `lint` and `typecheck`, and `--delta <ref>` on `gate`, all mean the changes since the merge base of `<ref>` and `HEAD`, committed or not. Selection counts untracked files as changed too, so `git add` is not needed for a new file to be selected. `fastgate gate --all` checks every default and affected target.

## `fastgate plan`

Shows the targets a run would check, each with its reasons (the changed path, the rule and its line, each `reaches` step), its tier and its last time. It runs nothing. `--rung lint`, `format` or `typecheck` plans the units instead of the test targets. `--explain <path>` shows what one path selects. Exit 0 means the plan was made; the `run_exit` field of `--json` says what a run would exit.

## `fastgate run`

Runs targets through their runners and judges each case against its budget. Cases are reconciled with the list the runner gave, so a case with no result is never a pass.

- Pick targets by name (`fastgate run core cli`, opt-in targets included), by change (`--changed main`), or take every default target (no argument).
- Narrow to cases with `--filter <text>` (a name that holds the text) or `--case <id>` (one whole case ID). A filter that matches nothing exits 2.
- By default a failure stops new work, then fastgate runs the unrun cases in the failing case's module. `--no-fail-fast` runs the whole selection.
- Output: a terminal gets a live view. Through a pipe the default is `--agent`, a short summary with the verdict, each failure in a few lines, the next command and the log path. `--headless` prints nothing and leaves the verdict to the exit code. `--verbose` prints every line. `--quiet` prints the summary. `--json` prints one document. `--events` streams JSON Lines (`08_json-and-exit-codes.md`).
- Every run writes a log. `--log <path>` puts it somewhere else. `fastgate last` shows the latest run and its log path, and `fastgate last --failed` shows the latest failed one.
- `--why --verbose` prints each target's result-cache decision. Reuse is on by default for a target with `cache-inputs = "declared"`. `--cache` also traces the other targets, so their passes can be reused; a program that uses ptrace, such as a leak checker or a test that starts a debugger, fails or hangs under the trace. `--no-cache` (alias `--rerun`) runs the selection fresh, stores no pass and skips the prune on exit (`04_cache.md`).

| Exit | Meaning |
|---|---|
| 0 | every selected case passed within its budget, or every changed path is ignored |
| 1 | a case failed, ran over its budget, or a target's build failed |
| 2 | a config error, an unknown target or ref, or a `--filter` or `--case` that matches no case |
| 3 | a selected case has no result, a report is missing, a case is unjudged, or nothing changed |

## `fastgate gate`

`--test-all` runs every automatic test target without the other rungs. Repeat `--test-target NAME` to run named test targets in the same gate.

Runs four rungs in two queue lanes: lint and typecheck in the edit lane, then test and check in the suite lane.

| Rung | What it runs |
|---|---|
| lint | selected lint and format units (`ruff`, `oxlint`, `oxfmt`, `clippy`, `rustfmt`) |
| typecheck | selected typecheck units (`mypy`, `ty`, `tsc`, `clippy`) over their full scope |
| test | the selected test targets, as `fastgate run` would, with result reuse on |
| check | the full `fastgate check` |

Each rung ends `passed`, `failed`, `could-not-run`, `interrupted` or `no-work`, and a rung after a failure or an interrupt shows `not-run`. A failed rung stops the ladder with exit 1. An interrupt stops it with exit 130. A rung that could not run leaves the ladder incomplete, the later rungs still run, and the gate exits 3. `no-work` means the changes reached no unit or target of that rung, and it passes. What a bare `fastgate gate` checks on a clean tree is in `SKILL.md` § Which command proves a change.

The lint and typecheck rungs each need a unit in the config, or the rung is `could-not-run` with FG9014 (`SKILL.md` § Which command proves a change). `--no-cache` (alias `--rerun`) runs all selected checks fresh. `--tree-cache` selects the question-tree store for this gate. `--test-target <name>` runs only that suite under the native gate’s queue and checkout lock. `--test-all` runs the default and affected test suites. `CTL_MERGE=1` keeps the full test selection and runs it fresh.

`--delta-git <ref>` is exactly `--delta <ref> --no-cache`, for a server or a deployment with no store. `fastgate --delta-git <ref>` is short for `fastgate gate --delta-git <ref>`; bare `fastgate` still opens the live view or prints the help.

- It selects by Git's diff from the merge base of `<ref>` and `HEAD`, with staged, unstaged, untracked and deleted paths, as `--delta` does. It trusts Git for which paths changed and for no verdict: every selected unit runs.
- It reads no stored verdict and stores none. Every cache row says `bypassed`, "reuse is off for --delta-git". Admission, the memory guard and the project's `gate-check` command stay.
- The JSON `mode` stays `delta`, and the `gate-check` command sees `FASTGATE_GATE_MODE=delta`, so a script reads it as a delta gate.
- With `--changed`, `--delta` or `--all` it exits 2.
- A ref that names no commit exits 3 with FG3002; in a shallow clone the error says the ref may not be fetched. A shallow clone whose fetched history holds no merge base exits 3 with FG3012 and the next command `git fetch --unshallow`; `git fetch --deepen=<n>` fetches less.

`--git <name>` gates one of this repository's worktrees from anywhere in the repository, as if fastgate ran inside it. `fastgate --git <name>` is short for `fastgate gate --git <name>`.

| You name | What happens | Exit |
|---|---|---|
| a worktree: its path, or the last parts of its path as `git worktree list` shows it, such as `slot-3` | The gate runs there: that worktree's config, its lock and its changes, with reuse as usual. The rows are the ones a gate run inside it gives. | as any gate |
| a branch or a commit | fastgate answers from stored passes alone, never from a checkout, and never touches the caller's. With `--all` or `--delta <base>`, every rung is `could-not-run` with "no stored answer", FG3014, because no pass that can be read without a checkout is stored yet. The next command gates a worktree that has the branch or commit checked out, uncommitted changes included, or lists the worktrees. Exit 1 never comes from the store alone. | 3 |
| a branch or a commit with `--changed` (the default), `--no-cache` or `--delta-git` | Refused with FG3013: each needs a worktree's files. | 2 |
| a name that is both a worktree and a branch, or two worktrees | Refused with FG3009. Write `worktree:<name>`, `branch:<name>` or `commit:<id>`. | 2 |
| a name that matches nothing, or a folder that is not a worktree top of this repository | Refused with FG3010 or FG3011. | 2 |

- A name that is absolute or starts with `.` is a path, read from the folder you run in. Any other name is tried as a worktree, a branch and a commit at once, and must be exactly one.
- The name is resolved once. The gate then enters the worktree, so other relative paths, such as `--config`, are read from inside it.
- `--git` with `--delta-git` or `--no-cache` on a worktree works as it does inside it.

A gate locks its checkout before it reads the changes and holds the lock until it ends. While another gate or a `fastgate run` in the same checkout holds it, a gate does not wait: it exits 3 at once with FG8011, "the gate could not lock the checkout", before it selects anything. Wait for the other one to finish, or gate another worktree.

| Exit | Meaning |
|---|---|
| 0 | the ladder passed, including its full config check |
| 1 | a rung failed and stopped the ladder |
| 2 | the command line is invalid |
| 3 | one or more required checks could not run |
| 130 | the ladder was interrupted |

## `fastgate lint` and `fastgate typecheck`

Each runs one rung of the gate on its own, under its own machine lease. Neither edits a file.

- `fastgate lint [unit]` runs the lint and format units over the files changed since the merge base of `--changed <ref>` (default `HEAD`). A change to `fastgate.toml` checks the unit’s whole scope. Tool config changes check the unit’s whole scope. rustfmt scopes config changes to the affected files. Clippy checks the selected packages in full.
- `fastgate typecheck [unit]` runs each selected typecheck unit over its whole scope. For Rust this runs Clippy or reuses an eligible Clippy verdict. The gate names the run that supplied a reused Rust pass.
- `--no-cache` on either command runs the selected units without verdict reuse.

Both exit 0 when every selected check passed or no change needed one, 1 for findings, 2 for a config or usage error, 3 when a selected check could not run, and 130 when the user interrupted it.

## Reading results afterwards

| Command | Shows |
|---|---|
| `fastgate last` | the latest retained run in this worktree, its failures and its log path; `--failed` finds the latest failed run. It exits 0 even when the run failed |
| `fastgate status` | each target's last recorded result in this worktree |
| `fastgate why <target>` | why a target was or was not selected; `--changed <ref>` for a change set, `--run <id>` from a retained run's evidence |
| `fastgate times` | the slowest test cases and how their time changed |
| `fastgate lint-tests` | tests that are too long, hold too much logic, wait on the real clock, or share state (`07_flaky-and-slow.md`) |
