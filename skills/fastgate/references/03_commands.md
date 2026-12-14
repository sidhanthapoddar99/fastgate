# The commands that check a change

Every command here reads `fastgate.toml` from the current folder upward, takes `--config <path>` to read another file, and takes `--json` for one document on stdout. `fastgate <command> --help` lists the exact flags and exit codes of the installed version.

## Which changes each command sees

The commands do not share one default, so name the change set every time:

| Command | With no selection flag | Branch work since `main` |
|---|---|---|
| `fastgate plan` | the full run: every default target | `--changed main` |
| `fastgate run` | the full run: every default target | `--changed main` (alias `--delta`) |
| `fastgate gate` | the uncommitted changes against `HEAD` (`--changed`) | `--delta main`; `--git <worktree>` gates another worktree |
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
- Output: a terminal gets a live view. Through a pipe the default is `--agent`, a short summary with the verdict, each failure in a few lines, the next command and the log path. `--headless` leaves the verdict to the exit code and keeps the log. `--json` prints one document. `--events` streams JSON Lines (`08_json-and-exit-codes.md`).
- Every run writes a log. `--log <path>` puts it somewhere else. `fastgate last` shows the latest run and its log path, and `fastgate last --failed` shows the latest failed one.
- `--why` shows run decisions, including build placement and Go build-cache configuration.
- A whole, unfiltered Rust target with `cache-inputs = "declared"` reuses its last verified pass by default, unless `[cache] reuse = false`. The declaration promises that its tests and build scripts read nothing in the checkout outside its packages, its `reads` and its `owns`, because fastgate cannot see a file a test opens through `CARGO_MANIFEST_DIR/..` or `include_str!`. A Rust target without it runs fresh, unless `--cache` or a written `[cache] reuse = true` asks. Its key holds the files Git sees in the folders of the packages it tests and of every local package they reach by path, the workspace's `Cargo.toml` and `Cargo.lock`, Cargo's configs and `rust-toolchain` files, its `reads` globs, its settings, the compiler's and Cargo's `-vV` reports, and every environment variable fastgate runs with apart from the machine's grant. A file outside those that a test or build script reads goes in the target's `reads`; a Git-ignored one also needs `include-ignored`. A package in a submodule or nested repository is refused. A target with `case-wrap` or an external tree always runs fresh. A pass with any retry is never kept. `--no-cache` runs every target fresh for the run.
- `--cache-shadow` reuses nothing: every target runs fresh, and each target's JSON row gets a `shadow` record. It says whether a verified pass would have let the run skip the target, the fresh run's time that reuse would have saved (`eligible_ms`, without a build it shared with a target that runs anyway), and whether the fresh run proved that same pass (`agreement`). A `disagreed` target failed or proved another pass, so its key missed a change; reuse is then disabled for it, as a disagreeing sample disables it. The record also lists each test executable the run built with its SHA-256, and whether it is unchanged, identical or different against the last complete pass in this checkout that built the same file. A target built with its group and built alone writes two files, and each is compared only with its own last pass. Use it to check the key before trusting reuse on a project.
- `--cache`, or `[cache] reuse = true` written in a config file, reuses the pass of every whole, unfiltered target, whether it declares its inputs or not: a Rust or Go target, a command with or without `junit`, a `per-file` command, and each part of a `parts` target under its own name. A target that declares nothing is keyed by the whole checkout (`04_cache.md`). With `cache-inputs = "declared"` the key is narrower, and the declaration covers every file in the checkout that the command reads. The key also holds the programs the command starts by its first word, its `wrap` and its steps (behind a version manager such as mise, pyenv or rustup, the version it picks), and every variable the target sees apart from the machine's grant. A target sees the same variables whether it may reuse a pass or not. A pass is looked up before the steps in `needs`, so a reused target starts none of them; for a target that declares its inputs, each such step must name its `inputs`, or the target runs fresh. A target runs fresh, and its `cache.why` says why, when an external tree feeds it, the project has a `[database]`, or its command chooses its own tests, such as `--changed`, `--lf`, `jest -o` or `nx affected`. A Go target's key holds `go version`, `go env` and the C compiler's version. A hit gives its origin run. `fastgate why <target>` explains the latest cache decision in this checkout.
- `run` and `gate` look for these passes before they ask the queue. A run or a `gate --test-all` whose targets are all answered takes no share and ends at once, even on a full machine, and reports `width` 0. Any other run asks only for the targets that are left. An answered target's verdict speaks for the files as they were at that look, so an edit during the wait needs another run.

| Exit | Meaning |
|---|---|
| 0 | every selected case passed within its budget, or every changed path is ignored |
| 1 | a case failed, ran over its budget, or a target's build failed |
| 2 | a config error, an unknown target or ref, or a `--filter` or `--case` that matches no case |
| 3 | a selected case has no result, a report is missing, a case is unjudged, or nothing changed |

## `fastgate gate`

`--test-all` runs every automatic test target without the other rungs. Repeat `--test-target NAME` to run named test targets in the same gate.

Runs lint, typecheck, test and check in order under one machine grant.

| Rung | What it runs |
|---|---|
| lint | selected lint and format units (`ruff`, `oxlint`, `oxfmt`, `clippy`, `rustfmt`) |
| typecheck | selected typecheck units (`mypy`, `ty`, `tsc`, `clippy`) over their full scope |
| test | the selected test targets, as `fastgate run` would |
| check | the full `fastgate check` |

Each rung ends `passed`, `failed`, `could-not-run`, `interrupted` or `no-work`, and a rung after a failure or an interrupt shows `not-run`. A failed rung stops the ladder with exit 1. An interrupt stops it with exit 130. A rung that could not run leaves the ladder incomplete, the later rungs still run, and the gate exits 3. `no-work` means the changes reached no unit or target of that rung, or the config has no unit for it, and the ladder goes on. What a bare `fastgate gate` checks on a clean tree is in `SKILL.md` § Which command proves a change.

A config with no lint or format unit, or no typecheck unit, gives that rung `no-work` with an FG9014 warning. The verdict line and `rungs_without_unit` in `--json` name it. When the config has units for a rung and none may run by itself, the rung is `could-not-run` with FG9014 and the gate exits 3. Selected checks run fresh by default, apart from Rust test targets, which reuse a verified pass as `run` does. `--cache` also enables verified pass reuse for every other eligible test target, and `--no-cache` runs every test target fresh and turns off mypy's cache. `--test-target <name>` runs only that suite under the native gate’s queue and checkout lock. `--test-all` runs the default and affected test suites.

Bare `fastgate` opens the live view or prints the help.

`--git <name>` gates one of this repository's worktrees from anywhere in the repository, as if fastgate ran inside it. `fastgate --git <name>` is short for `fastgate gate --git <name>`.

| You name | What happens | Exit |
|---|---|---|
| a worktree: its path, or the last parts of its path as `git worktree list` shows it, such as `slot-3` | The gate runs there: that worktree's config, its lock and its changes. The rows are the ones a gate run inside it gives. | as any gate |
| a branch or a commit | Refused with FG3013. Run the gate in a worktree where the code is checked out. | 2 |
| a name that is both a worktree and a branch, or two worktrees | Refused with FG3009. Write `worktree:<name>`, `branch:<name>` or `commit:<id>`. | 2 |
| a name that matches nothing, or a folder that is not a worktree top of this repository | Refused with FG3010 or FG3011. | 2 |

- A name that is absolute or starts with `.` is a path, read from the folder you run in. Any other name is tried as a worktree, a branch and a commit at once, and must be exactly one.
- The name is resolved once. The gate then enters the worktree, so other relative paths, such as `--config`, are read from inside it.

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
- `fastgate typecheck [unit]` runs each selected typecheck unit over its whole scope. For Rust this runs Clippy. Within one gate, a verified lint invocation can also satisfy typecheck when the invocation and inputs match.

Both exit 0 when every selected check passed or no change needed one, 1 for findings, 2 for a config or usage error, 3 when a selected check could not run, and 130 when the user interrupted it.

## Reading results afterwards

| Command | Shows |
|---|---|
| `fastgate last` | the latest retained run in this worktree, its failures and its log path; `--failed` finds the latest failed run. It exits 0 even when the run failed |
| `fastgate status` | each target's last recorded result in this worktree |
| `fastgate why <target>` | why a target was or was not selected; `--changed <ref>` for a change set, `--run <id>` from a retained run's evidence |
| `fastgate times` | the slowest test cases and how their time changed |
