---
name: fastgate
description: Set up, run and read fastgate, the command-line program that runs a project's tests, lint and type checks, reuses every pass a change cannot affect, and shares one machine between many runs. Use it whenever a repository has a `.fastgate/` folder or the user mentions fastgate; to add it to a project beyond what `fastgate init` writes: a monorepo, several languages, databases, containers or other services for tests, generated files, the project's own linters, or a CI to match; to write or fix the YAML in `.fastgate/`; to run or read `fastgate run`, `plan`, `why` or `last`; to replace an old `fastgate gate`, `lint` or `typecheck` call; for an FG code such as FG6021 or exit 3; to parse its `--json`; to find out why a check reruns, waits, is slow or is flaky, or to make a config faster. Use it too to decide a project's testing setup: which kinds of test and where they live, linters, complexity limits, dead-code, security or copy-paste checks and git hooks, or a faster suite; when a stage closes and a review pass is due (adversarial, frozen-build, security, licence, instruction); to find or convert implicit state machines; to run only the tests a change touches; or to keep agents' test runs from overloading one machine.
---

# fastgate

fastgate runs a project's tests, lint, format and type checks with the project's own tools. It keeps each pass with everything that the check read, so an unchanged check answers in about a tenth of a second, in any worktree. Every run on the machine that has work to do waits its turn in one queue.

The config is a folder of YAML files, `.fastgate/`:

- a **boundary** is one part of the code: its files, its language, its checks;
- a **language** file holds what is the same for all boundaries of that language;
- a **recipe** makes files that a check needs, such as generated types;
- a **resource** is a service that stays on while tests run, such as a database.
- a **project rule** in `rules/*.yaml` checks folder contents or requires paths for each matching file.

This skill is also the one home for testing practice: which checks and tests a project runs, where they live, how fast they must be, the review passes that a second party runs, and how hidden state machines are found. Pages 13 to 17 hold it.

## Before you act

Find your task in the table. Open its file before your first command or edit, because this page holds only what every task needs, and the file holds the traps that agents who skip it fall into.

| Your task | Open first |
|---|---|
| Set fastgate up in a project, or extend what `fastgate init` wrote | `references/05_setup.md`, then the nearest template below |
| Write or change a boundary: its files, tests, lint, format, type check, or the project's own commands | `references/20_boundaries.md` |
| Set how a language is tested or built: its tools, threads, build folders | `references/20_boundaries.md` § Languages |
| Make files before a check reads them: generated types, a built program, a prepared corpus | `references/21_recipes.md` |
| Give tests a service: a database, a container, a Compose stack, a local server, an account elsewhere | `references/18_resources.md`, then `templates/resources/` |
| Settings of the whole project or of the computer, `{name}` in a text, limits, `.fastignore`, skipping a test, known vulnerabilities, `fastgate check` | `references/02_config.md` |
| Turn an `AGENTS.md` convention into a project rule, such as requiring a `clippy.toml` beside each crate manifest | `references/02_config.md` § Project rules, then `templates/complete/rules/comprehensive.yaml` |
| Check the project's rules or look them up for a path with `fastgate inspect` | `references/03_commands.md` § `fastgate inspect` |
| See a whole config for several languages, generated code, databases or own commands | `references/12_worked-examples.md` |
| Look up one option and its normal value | `templates/complete/`, then `fastgate config explain <key>` |
| Choose a command, and which changes and kinds of check it takes: `run`, `plan` | `references/03_commands.md` |
| A call of `fastgate gate`, `lint` or `typecheck` ends with FG1039 | `references/03_commands.md` § Old commands |
| Land a branch once a full run passes on the merged tree | `references/03_commands.md` § `fastgate merge` |
| A check runs every time, or a pass looks wrong | `references/04_reuse.md` § A check runs every time? |
| Make the config fast: you wrote or changed `.fastgate/`, or a small edit runs more than it should | `optimizations/00_index.md`: its check, then the page of the trap that it finds |
| Read a failed run or an FG code | `references/10_fg-codes.md` |
| A run ended with a line `warning FG…`, or the user wants to ignore a warning | `references/19_analyze.md` § Ignore a warning |
| A test is flaky, slow or hangs, or ran over its time limit | `references/07_flaky-and-slow.md` |
| A run waits, or stops for memory | `references/06_queue-and-status.md` |
| Say where the time of runs went, why one run took so long, whether something got faster, what goes red again and again: `fastgate analyze` | `references/19_analyze.md` |
| Parse `--json` or the event stream, or branch on the exit code | `references/08_json-and-exit-codes.md` |
| Call fastgate from a script or CI | `references/09_wiring.md` |
| Install fastgate, update it or pin its version | `references/01_install.md` |
| See which projects fastgate keeps something of, or remove one | `references/03_commands.md` § `fastgate projects` |
| fastgate itself crashed, kept a wrong pass or gave an unclear error, or its maintainers ask for its logs | `references/11_report.md` |
| Choose a project's checks: linters and their complexity limits, layer rules, dead-code, security, secret or copy-paste scans, git hooks | `references/13_static-checks.md` |
| Write, place or fix a test; choose its kind; add an integration, database, browser, property or benchmark suite | `references/14_tests-and-suites.md` |
| Make tests or the whole run faster, or slim a Rust test build | `references/15_test-speed.md`, after `references/07_flaky-and-slow.md` for a slow test |
| Write tests that keep their pass, write less to disk or build less after an edit; act on a suggestion of `fastgate improve` | `optimizations/12_tests-that-keep-their-pass.md` |
| A stage closes, a brief changed, or the user asks for a review | `references/16_review.md` |
| Code keeps state between calls; a stuck-state or lost-work bug keeps coming back; find or convert state machines | `references/17_state-machines.md` |

## Optimizations

A config or a test can be right, green and slow. `optimizations/` holds the traps that make it so, one page for each: how to see it, the slow form, the fast one, and the proof. `optimizations/00_index.md` lists the pages with their purpose, and has a check of six steps. **Go through that check after each change of `.fastgate/`**, because no message points at such a trap.

## Templates

To copy, as `templates/<shape>/.fastgate/`. The comment at the top of its `fastgate.yaml` names the tree that it fits:

| Template | Fits |
|---|---|
| `starter` | a repository with no app yet: its own check script as the one check, and lint and type check left out until the first app |
| `python`, `bun-web`, `go`, `cmake`, `dotnet` | one project of that language: pytest, a Bun web app, a Go workspace, CMake with CTest, a .NET solution |
| `uv-workspace` | a Python workspace: a library and a service that imports it, in one environment |
| `rust-workspace` | a Cargo workspace of many crates |
| `js-workspaces` | a TypeScript monorepo with a different test tool in some packages |
| `monorepo` | a TypeScript app and a Python service that share data files |
| `fullstack` | a Rust backend with PostgreSQL and Redis, a frontend, an API schema that both read, and a browser suite |
| `apps-stack` | apps under `apps/`: a Python API, a Rust engine, a Vite app, a shared package, one PostgreSQL schema, and dead-code, security, copy-paste, property and benchmark checks that run by name |

Single files to copy into `.fastgate/`: `templates/scripts/pg.sh` with `templates/resources/database.yaml` (PostgreSQL in Docker, a fresh copy for each test), `templates/resources/services.yaml` with `templates/compose.test.yaml` and `templates/scripts/token.sh` (a Compose service, a program in the background, an account elsewhere), `templates/recipes/sqlx-prepare.yaml`.

`templates/complete/` shows every option once. Many values there are examples: `fastgate config explain <key>` names the normal one. It is there to look things up. Do not copy it, because a value that is written down no longer follows the program. A single Rust crate, Go module or TypeScript app needs no template, because `fastgate init` writes its config.

When this skill and the installed program disagree, follow the program:

- `fastgate <command> --help` gives the flags, defaults and exit codes, `fastgate help --json` all of them at once. Look a flag up there before you use one that this skill does not name.
- `fastgate config schema` gives every key of `fastgate.yaml`. Use `--boundary`, `--language <name>`, `--recipe`, `--resource`, `--rules`, `--skip` and `--home` for the other files. `fastgate config explain <key>` gives one key.
- `fastgate explain <code>` gives what an FG code means and its fix.
- `fastgate why <check>` says why a check ran or was reused.

## Old commands

Since 0.12.0, `fastgate run api` takes the boundary's lint, type checks and own checks along with its tests. Use `fastgate run api --only tests` for the old scope. `fastgate plan --json` also lists lint and type checks as readers. Give scripts that expect only test readers `fastgate plan --only tests --json`.

## Prove a change

Shared settings in `.fastgate/` count as soon as you write them. Commit each `.fastignore` before you rely on reuse. Run fastgate on the checkout that you edited: from another folder add `--dir <folder>` or `--worktree <branch>`. The verdict line ends with the checkout that it tested, so read it before you report.

```sh
fastgate run api.unit web.unit --agent       # the checks that you work on, all in one command
fastgate run api.unit web.unit --filter login --filter invoice --agent   # only the tests with one of these texts in their name
fastgate run --only tests --delta main --agent   # the tests that the branch reaches, while you work
fastgate run --delta main                    # before you hand over: lint, types, tests, own checks that the branch reaches
fastgate drift --base main                   # did the branch weaken a test? (exit 1 if so)
fastgate run                                 # the whole project; what did not change answers from its last pass
```

- **You are not the scheduler.** Name every check in one command: ten checks are one `fastgate run` with ten names, never ten runs one after another. fastgate alone decides what runs when and on how many threads, because only it sees the free cores and memory. Each further command pays its own start, build check and wait, and leaves cores idle meanwhile. After the first red test fastgate starts nothing new: add `--no-fail-fast` when you want the result of every check, and never run the rest one by one. Don't split the checks for memory, threads or a database either: when they only pass one by one, something has a limit that is too small, so find and repair that (`references/07_flaky-and-slow.md`).
- **`fastgate run` is the one command.** Without a name it takes lint, types, tests and the project's own checks. `--only lint,types` takes some of these kinds, and a name one check of any kind: `fastgate run api.lint`.
- **`--filter` holds for all named checks.** A test runs when its name has one of the texts. A check without such a test runs nothing and only warns. A text that no test of any check has ends the run with exit 2 (FG6030), so take the text from a test's name.
- **Name the right changes.** `--delta <branch>` takes all work since that branch, and `--delta HEAD` only the uncommitted work, so it passes on a clean tree having tested nothing.
- **Prove a change with `fastgate run --delta <branch>` or a bare `fastgate run`**, because a run with a name, `--only`, `--filter` or `--case` leaves checks out. Its last line, `not checked: …`, says which. When a run exits 3 with FG9016, read `references/03_commands.md` § What a run checks.
- **Answer each `fastgate drift` finding** in your reply: say why a test changed, or undo the change.
- **Leave out `--no-cache`**, because a reused pass counts. Only the search for a flaky test needs it. Before a release name all checks with `reuse: false` in one `fastgate run`: they run fresh without the flag.
- `fastgate run --all` includes the groups with `when: asked`. Read their commands first, because they are often slow or reach real services.
- **Tell the user about each open `warning FG…`** above the verdict: what it is, what it costs and what you suggest. It turns no run red (`references/19_analyze.md` § Ignore a warning).
- **When fastgate itself is the problem, ask the user whether to report it**, and let yes or no be enough: a crash, a wrong refusal, a wait or few threads without a reason, a run that got slower with an update, or a suggestion of yours. `references/11_report.md` has the question and the two commands. When a run ends with `fastgate's own fault, not reported yet …`, fastgate has found the fault itself. The line comes each time and says whether the fault was reported: you decide when to ask the user, and run the commands that the line gives for a yes or a no.
- **Report green only for exit 0 over named changes.** Name the command that proved it, so the user can run it again.

## What you decide

**Decide these yourself and keep going:** names, paths and `uses` of a boundary, which projects that `init` left out to add, which command proves the change, the kind of a test and where its file goes, the fix for a red check, and the state-machine check on a change that adds state kept between calls (`references/17_state-machines.md` § Checking one change).

**Decide these, then name each one in your reply,** because each makes fastgate prove less:

- a higher `limit` or `case-limit`;
- a new line in `.fastignore`, or `reads` that lists less than a command opens;
- `when: asked` or `change`, `reuse: false`, a `container-images` list;
- `except` under `lint`, `format` or `typecheck`, one of them set to `false`, or `gate.without`.

**Recommend these with their reason, then wait for the user's yes,** because each costs time on every run: a check that the project doesn't run yet, beyond lint, format, types and tests, a git hook, a browser, integration, property or benchmark suite, a changed lint threshold, and a review pass whose standing rule is `on request`. What its CI or scripts run already goes in without asking. Name it in your reply.

**Stop and ask the user before:**

- installing or upgrading fastgate or its skill, or choosing the version of a new tool, because a version from memory is a guess. A tool at the version that the project pins needs no yes;
- an edit of `~/.fastgate/fastgate.yaml`, and `--set reserve…` outside CI, because these change every project on the machine;
- `FASTGATE_GUARD=off` outside CI, because it removes the memory guard, and `fastgate doctor --fix`, because it changes the user's systemd settings;
- a line in `.fastgate/skip.yaml`, because a skipped test proves nothing until its day (`references/02_config.md` § Skip one test until a day);
- `fastgate queue cancel` on a run that you did not start;
- `fastgate improve set <ID> ignored`, because nobody sees that warning again until it costs twice as much (`references/19_analyze.md` § Ignore a warning);
- `fastgate report send`, because it posts a public issue. A user who asked you to report it has already said yes (`references/11_report.md`);
- a state-machine scan, the explicit form that a project uses, and a conversion that changes a saved format, live data or an app boundary (`references/17_state-machines.md`).

## Hard limits

- Never report exit 3, `could_not_run`, `not_run` or `unknown` as a pass, because fastgate uses them exactly when nothing is known.
- Never delete, move or edit anything else in fastgate's home (`~/.fastgate`, or `$FASTGATE_HOME`) by hand, because it holds every project's passes and timings. `fastgate cache prune` cleans it, `fastgate projects remove` takes a project out, and `fastgate help home-folder` names the few repairs.
- Never write a password, a token or a real address into `.fastgate/`, and never read or hand on a `.env` file.
