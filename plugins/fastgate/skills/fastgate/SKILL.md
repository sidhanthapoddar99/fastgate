---
name: fastgate
description: Set up, run and read fastgate, the command-line program that runs a project's tests, lint and type checks, reuses every pass a change cannot affect, and shares one machine between many runs. Use it whenever a repository has a fastgate.toml or the user mentions fastgate; to add fastgate to a project or set it up beyond what `fastgate init` writes: a monorepo, a Rust workspace, several languages, database or Docker suites, steps that build what tests read, the project's own linters in the gate, or a CI to match; to write or fix fastgate.toml, its targets or boundaries; to run or read `fastgate run`, `gate`, `plan`, `why` or `last`; for an FG code such as FG6021 or exit 3; to parse its `--json`; to find out why a target reruns, waits, is slow or is flaky. Use it too to decide a project's testing setup: which kinds of test and where they live, which linters, complexity limits, dead-code, security or copy-paste checks and git hooks it runs, or how to make its suite faster; when a stage closes and a review pass is due (adversarial, frozen-build, security, licence, instruction); to scan for or convert implicit state machines; to run only the tests a change touches; or to keep agents' test runs from overloading one machine.
---

# fastgate

fastgate runs the targets in the project's config, each one a test suite, linter or type checker of the project, with the project's own tools. It keeps each pass with everything the target read, so an unchanged target answers in about a tenth of a second, in any worktree. Every run on the machine that has work to do waits its turn in one queue.

This skill is also the one home for testing practice: which checks and tests a project runs, where they live, how fast they must be, the review passes a second party runs, and how hidden state machines are found and made explicit. Pages 13 to 17 hold it.

## Before you act

Find your task in the table. Open its file before your first command or edit for the task, because this page holds only what every task needs, and the file holds the steps and the traps that agents who skip it fall into.

| Your task | Open first |
|---|---|
| Set fastgate up in a project, or extend what `fastgate init` wrote | `references/05_setup.md`, then the nearest template below |
| Configure a complex project: several languages, steps that build what tests read, database suites, Docker services, or the project's own linters in the gate | `references/12_worked-examples.md`, then the key detail in `references/02_config.md` |
| Give tests a PostgreSQL database: a fresh copy for each Rust case or each run of a command target, whole Rust modules, or a server for each pytest-xdist worker | `references/02_config.md` § A fresh database for each case, then `fastgate config schema --boundary` for `case-prefixes` and `worker-urls-env`, and `fastgate config schema` for the hooks `before-rename` and `expand` |
| Give a command, Rust case or unsplit pytest suite what it needs outside the checkout, such as a container, a Compose stack, a local server, a prepared file, or a database as plain commands. Write or fix a file in `.fastgate/resources/` | `references/18_resources.md`, then the nearest file in `recipes/` |
| Install fastgate or pin its version | `references/01_install.md` |
| Move a project set up under 0.2 to 0.3, or a run stops with FG2047 | `references/01_install.md` § After an update from 0.2 to 0.3 |
| Add or change a target, a rule, a boundary, a step, a database, a lint or typecheck unit, or a command the gate runs on its lint, typecheck or check rung | `references/02_config.md` |
| Migrate old ignore settings, change a `.fastignore` file or resolve FG2059 | `references/02_config.md` § A project with the older layout and § Paths every boundary leaves out |
| Choose a command, and which changes it checks: `run`, `gate`, `lint`, `typecheck`, `plan` | `references/03_commands.md` |
| Land a branch once its merged tree passes the gate: `fastgate merge` and `[merge]` | `references/03_commands.md` § `fastgate merge` |
| A target runs every time, or a pass looks wrong | `references/04_reuse.md` § A target runs every time? |
| Read a failed run or an FG code | `references/10_fg-codes.md` |
| A test is flaky or slow, or a case ran over its time limit | `references/07_flaky-and-slow.md` |
| A run waits, or stops for memory | `references/06_queue-and-status.md` |
| Say where the time of many runs went, or why one run took so long or failed, by the run ID a person gives you or from another machine's export: `fastgate analyze` | `references/19_analyze.md` |
| Parse `--json` or the event stream, or branch on the exit code | `references/08_json-and-exit-codes.md` |
| Call fastgate from a gate script or CI | `references/09_wiring.md` |
| fastgate itself crashed, kept a wrong pass or gave an unclear error, or its maintainers ask for its logs | `references/11_report.md` |
| Choose a project's checks: linters and their complexity limits, layer rules, dead-code, security, secret or copy-paste scans, git hooks, or a project's own check script | `references/13_static-checks.md` |
| Write, place or fix a test; choose its kind; add an integration, database, Docker, browser, property or benchmark suite | `references/14_tests-and-suites.md` |
| Make tests or the gate faster, size a database suite, or slim a Rust test build | `references/15_test-speed.md`, after `references/07_flaky-and-slow.md` for a slow case |
| A stage closes, a brief changed, or the user asks for a review: which review pass to offer and how it runs | `references/16_review.md` |
| Code keeps state between calls; a stuck-state or lost-work bug keeps coming back; find or convert state machines | `references/17_state-machines.md` |

The templates are the folders `templates/<shape>/`, each with a `fastgate.toml` and its `.fastgate/` folder. The top comment of each `fastgate.toml` names the tree it fits:

| Template | Fits |
|---|---|
| `starter` | a repository with no app yet: its own check script, `scripts/check.sh` or the command it names, as the one test target, so the gate can pass, and the lint and typecheck rungs left out until the first app |
| `python`, `bun-web`, `go`, `cmake`, `dotnet` | one project of that language: pytest, a Bun web app, Go modules, CMake with CTest, a .NET solution |
| `rust-workspace` | a Cargo workspace of many crates |
| `js-workspaces` | a TypeScript monorepo with a different test tool per package |
| `monorepo` | a TypeScript app and a Python service that share data files |
| `fullstack` | a Rust backend with PostgreSQL and Redis in Docker, a frontend, an API schema both read, and a browser suite |
| `apps-stack` | apps under `apps/`: a Python API on pytest-xdist workers, SQLx migrations, a Rust engine, a Vite app and a shared package, with dead-code, security, secret, copy-paste, property-test and benchmark checks as opt-in units |

When this skill and the installed program disagree, follow the program, because it describes its own version:

- `fastgate <command> --help` gives the flags, defaults and exit codes. `fastgate help --json` gives every command, flag, default and variable of the installed version, and `fastgate --skill` its short agent guide. Look a flag up there before you use one this skill does not name.
- `fastgate config schema` gives every key a project file takes, `--boundary` a boundary's file, `--resource` a service file, `--fragment` an included file or `fastgate.extra.json`, and `--global` the home's file. `fastgate config explain <key>` gives one key.
- `fastgate explain <code>` gives what an FG code means and its fix.
- `fastgate why <target>` says why a target, or a lint or typecheck unit, ran or was reused.

## Prove a change

Upgrading to 0.5.0? Nothing has to move: `[database.<name>]` still works. fastgate now reads `.fastgate/resources/`, so a file there that is no resource file stops the config load. Describe a new service, stack or database as a resource file (`references/01_install.md` § After an update to 0.5.0).

Upgrading to 0.4.5? Nothing stops, but batch the texts you check with a repeated `--filter`, the live view hides narrowed runs until `n`, and `fastgate improve` follows each suggestion's status (`references/01_install.md` § After an update to 0.4.5).

Upgrading to 0.4.4? No migration is needed, but a target whose only Podman use is in a step needs Docker to answer for its `container-images`, a `**` read no longer counts `__pycache__`, a reserved database schema stops the load with FG2013, and a shared database server stops itself when idle (`references/01_install.md` § After an update to 0.4.4).

Upgrading to 0.4.3? A project whose `min-version` is below 0.4.2 stops with FG2060 until `fastgate config migrate` runs, and each database case holds 16 connections on every machine unless `connections-per-case` raises it. Two known limits can stop consumers of shared steps with FG6025 (`references/01_install.md` § After an update to 0.4.3).

Upgrading to 0.4.2? Projects with `.fastgate/.fastignore`, `[cache] exclude` or `include-ignored` must run `fastgate config migrate`. Review the preview first (`references/01_install.md` § After an update to 0.4.2). For TypeScript, 0.4.2 can choose `bun check` for an existing `tsc` unit. Check the choice with `fastgate why <unit>`.

Project commands require `fastgate.toml`. Machine commands, help and `init` work anywhere. Each test target stands in the file of the boundary it tests, `.fastgate/boundaries/<name>.toml`. Commit `fastgate.toml`, the shared files in `.fastgate/` and each `.fastignore` before you rely on reuse, because no pass is reused while they differ from `HEAD`. `fastgate run --all` includes opt-in targets, so read their commands first, because opt-in suites are often slow or reach services.

Run fastgate on the checkout you edited. From another folder, add `--dir <folder>` or `--worktree <branch>` to any command, because a green for another checkout proves nothing about your change. The verdict line of `run` and `gate` ends with the checkout it tested, so read it before you report.

```sh
fastgate run TARGET --filter CASE --agent  # one case, while you edit; repeat --filter for several (0.4.5)
fastgate run --changed main --agent        # the tests the branch reaches, while you work
fastgate gate --delta main                 # before you hand over: lint, type checks, tests and the project's checks
fastgate drift --base main                 # did the branch weaken a test? (exit 1 if so)
fastgate gate --all                        # the whole project, with lint and type checks
```

- Name the change set, the changes a command checks, every time, because a bare `fastgate gate` checks only uncommitted changes and so passes on a clean tree having tested nothing. On `run`, `--changed HEAD` names your uncommitted work and `--changed <branch>` all work since that branch. On `gate`, name branch work with `--delta <branch>`, because its `--changed` takes no branch.
- Prove a change with `fastgate gate`, not `fastgate lint` and `fastgate typecheck`, because only the gate runs the project's command units. Read `references/03_commands.md` § `fastgate gate` when it exits 3 with FG9016.
- Answer each `fastgate drift` finding in your reply: say why a test changed, or undo the change.
- Leave out `--no-cache`, because a reused pass counts and fastgate already reruns a sample of reused targets to check itself. One case needs a fresh run: before a release, run each target with `cache-inputs = "never"` by name, because a gate with nothing else to run answers for it from its green run in a gate of the last 24 hours.
- Report green only for exit 0 over a named change set. Name the command that proved it, so the user can run it again.

## When you run this skill

Decide these yourself and keep going: names, boundary paths and dependencies, filters for files no check reads, which projects that `init` left out to add, which command proves the change, the kind of a test and where its file goes, the fix for a red check, and the state-machine check on a change that adds state kept between calls (`references/17_state-machines.md` § Checking one change).

Recommend these with their reason, then wait for the user's yes, because each one costs time on every run or spends a second party's time: a check beyond the four rungs' floor, a git hook, a browser, integration, property or benchmark suite, a changed lint threshold, and a review pass whose standing rule is `on request`.

fastgate does these by itself, so leave them out:

- Do not copy Cargo's `[env]` table into a target's `env`. The built-in Rust runner gives its tests those variables, as `cargo test` does, and a copy in `env` would win over the Cargo config and drift from it.
- You need not write `cache-inputs = "never"` on a target whose `launcher` ends in `{args}`, because it always runs fresh.

Decide these yourself, then name each one in your reply, because each one makes fastgate prove less and the user must know what it left out:

- a larger `budget`, or a target in the heavy tier;
- any new `.fastignore` rule, because it can hide tracked test data across boundaries. Prefer `/logs/` in the root file for root output. Bare `logs` matches at any depth (`references/04_reuse.md` § File inputs).
- `cache-inputs = "declared"`, each `data-readers` entry, each entry of the reads table and each `container-images` list;
- `selection = "opt-in"`;
- a rung in `[gate] without`, because the gate then passes with nothing checked there;
- a `launcher` that ends in `{args}`, because the project's own command then picks which test files run.

Stop and ask the user before:

- installing or upgrading fastgate or its skill, because a program installed for the account is the user's to choose;
- `FASTGATE_GUARD=off` outside CI, because it removes the memory guard;
- `fastgate doctor --fix`, because it changes the user's systemd settings;
- `--set reserve.cpu=...`, `reserve.memory` or `reserve.memory-floor` outside CI or a machine kept for one job, because it lets one command take the part of the machine that fastgate keeps free for everything else;
- `fastgate queue cancel` on a run you did not start, because the queue holds every project's runs on the machine;
- `fastgate report send`, because it posts a public issue that cannot be taken back. A user who asked you to report it has already said yes (`references/11_report.md`);
- choosing the version of a tool a new check needs, because a version from memory is a guess that installs;
- a state-machine scan, the explicit form a project uses, and a conversion that changes device output, a saved format, live data or an app boundary (`references/17_state-machines.md`), because those are the user's choices or cannot be undone by a revert.

## Hard limits

- Never report exit 3, `could-not-run`, `not-run` or `unknown` as a pass, because fastgate uses them exactly when nothing is known.
- Never delete, move or edit anything in fastgate's home (`~/.fastgate`, or `$FASTGATE_HOME`) by hand, because it holds every project's passes and timings. `fastgate cache prune` cleans it, and `fastgate help home-folder` names the few repairs, each of which needs the user's word.
