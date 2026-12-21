# Set fastgate up in a real project

`fastgate init` writes the smallest config that runs the tests its manifests prove. A real project needs more: a workspace of many crates, several languages, a backend with a database and services, a frontend, shared data, slow suites and a CI to match. This page is the whole procedure. Follow its steps in order, because each one feeds the next.

The facts about each key live in `02_config.md` and `04_reuse.md`. This page says when you need a key and points there.

## Contents

- 1. Survey the project
- 2. Run `fastgate init`
- 3. Complete the config
- 4. Verify
- 5. Decide, record and ask

## 1. Survey the project

Read the project before you write any config, because a target that misses what CI runs, or a boundary that misses what a test reads, gives a green that proves nothing. Work from the files Git tracks, because `fastgate check` reads only those.

```sh
git ls-files | grep -E '(^|/)(Cargo\.toml|package\.json|pnpm-workspace\.yaml|pyproject\.toml|go\.(mod|work)|CMakeLists\.txt|CMakePresets\.json)$|\.(sln|slnx|csproj|fsproj)$'
git ls-files '.github/workflows/*' .gitlab-ci.yml .circleci Jenkinsfile Makefile justfile Taskfile.yml 'scripts/*'
git ls-files '*compose*.y*ml' '*Dockerfile*' '.devcontainer/*'
```

| Look at | What to find | What it decides |
|---|---|---|
| Manifests and workspaces | Cargo's `[workspace]` `members` and `exclude`, and a `[workspace]` below the top one; `workspaces` in `package.json` and `pnpm-workspace.yaml`; `[tool.uv.workspace]`; the `use` lines of `go.work`; the solutions and test projects of .NET | the boundaries, targets and shared dependencies |
| Lockfiles | `Cargo.lock`, `bun.lock`, `pnpm-lock.yaml`, `package-lock.json`, `yarn.lock`, `uv.lock`, `poetry.lock`, `go.sum`, `packages.lock.json` | each must be tracked. Rust builds with `--locked` (FG6020), and .NET keeps no pass without its lockfile when a version floats |
| Toolchain pins | `rust-toolchain.toml`, `.mise.toml`, `.tool-versions`, `.python-version`, `.nvmrc`, `global.json`, `toolchain` in `go.mod` | Clippy and rustfmt units need one exact Rust release (FG9004). An unpinned tool gives another pass on another machine |
| CI | every step that tests, lints or typechecks: its command, flags, features, variables and `services:` | the targets and units, with their `features`, `args`, `env` and `run-ignored` |
| Task runners | `Makefile`, `justfile`, `Taskfile.yml`, the `scripts` of `package.json`, `scripts/`, `cargo xtask` | the project's own test entry: the variables it sets, the services it starts, the steps before the tests |
| Services | Compose files, Dockerfiles, `.devcontainer`, `services:` in CI, Testcontainers in the dependencies | a resource file (`18_resources.md`), `database`, a `[step.<name>]`, `container-images` |
| Databases | `migrations/`, `db/migrate/`, `alembic/`, `prisma/`, `.sqlx/`, `DATABASE_URL` in test code, database tests that carry `#[ignore]` | `[database.<name>]` for Rust cases, a pytest-xdist suite and `command` targets, containers for the rest |
| Data and fixtures | `fixtures/`, `testdata/`, snapshots, golden files; in tests, paths that leave their own folder: `../`, `CARGO_MANIFEST_DIR`, `include_str!`, `__file__`, `__dirname` | `paths`, `uses`, `reads`, `data-readers` and the reads table |
| Generated files | `build.rs`, `.proto` and OpenAPI generators, `*.gen.*`, `generated/`: tracked, or written by a build or a test | which boundaries need them and whether they need an explicit `include` |
| What tests read at run time | variables, the network, the home folder, the clock, the checkout's own path | `env`, `[cache] pass-env`, `path-independent`, `cache-inputs = "never"` |
| Slow or special suites | `#[ignore]`, pytest markers, Go build tags, CTest labels, separate test projects, browser suites | targets with `selection = "opt-in"`, `tier`, `budget` |

Write down every test, lint and typecheck command that CI runs. Step 4 checks the config against that list.

## 2. Run `fastgate init`

1. Run `fastgate --version`. If it is missing, read `01_install.md` and ask the user before you install it.
2. Run `fastgate init` in the repository's top folder. In a project that already has a `fastgate.toml`, run `fastgate init --print` instead and compare, because `init` replaces no file. FG2057 means the layout or ignore settings need migration. For 0.4.2, follow `01_install.md` § After an update to 0.4.2 before continuing. `02_config.md` § `fastgate init` says what it writes and what it leaves to you.
3. Read every `# Not covered:` line in `fastgate.toml` and in its output. Each one is a decision: add a target, or leave the project out and say why in your reply.
4. Look at each `command` target that `init` made from a JS `test` script. When the script runs one test tool after steps that build or generate, put those steps in a `[step.<name>]` and run the tool's own runner, because a `command` target judges the whole script as one case.
5. When `init` gave a JS workspace root one target, decide whether one target per package serves better, in place of the root's. One per package lets a change run only the packages it reaches.

## 3. Complete the config

Compare the nearest template in `SKILL.md` § Before you act with the survey. Its top comment names the tree it fits. Assign every test target and check unit to a boundary. Include the opt-in suites in this review.

Map each source tree, lockfile, shared fixture and toolchain file to its consumers. Check the generated paths against that map. An ordinary unclaimed edit selects nothing. See `02_config.md` § Boundaries, filters and warnings for a complete example.

### Rust

| When | Write | Read |
|---|---|---|
| a workspace of many crates | one target for the whole workspace, with no `packages`. A run over a change then runs only the crates the edit reaches, from Cargo's own graph. Put the workspace manifests, crates and toolchain in its boundary | `04_reuse.md` § Runs over a change: Rust and Go packages |
| crates that need other settings: features, cases marked `#[ignore]`, a database, variables | one more target for each, with `packages` and those keys. When only some modules of a crate need them, select those modules with `case-prefixes` (`02_config.md` § Rust targets). Assign it to the workspace boundary or a narrower boundary that includes its dependencies. Keep such keys off the whole-workspace target, because most of them make a run over a change run every crate | `02_config.md` § Targets, § Rust targets; `04_reuse.md` § Runs over a change: Rust and Go packages |
| data files that tests of another crate read | `data-readers` on the whole-workspace target | `02_config.md` § Which packages a changed data file runs |
| a nested workspace, or a package the top workspace excludes | a target with `manifest` and a separate boundary for its folder. Its Clippy unit takes that folder as `root` | `02_config.md` § Targets, § Clippy and rustfmt |
| doctests | keep the default test kinds. Include any Markdown file that feeds a doctest. An uncertain doctest scan can prevent reuse | `04_reuse.md` § The reads table |

### Other languages

| When | Write | Read |
|---|---|---|
| several projects in one repository | one boundary per project with a target for each suite. Put `uses` on the consumer to track the projects it imports | `02_config.md` § Selection: from changed paths to targets |
| Python with uv or Poetry | a `pytest` target with `cwd` at the folder of its settings. Run `uv sync` or `poetry install` first: fastgate finds `.venv` or `venv` from `cwd` up, asks Poetry for its own, and installs nothing. A venv named `.env` stops the run, because fastgate never opens that name: rename it to `.venv`. `paths` runs one part of the suite, `args` takes markers such as `["-m", "not slow"]`, and `split = false` keeps every file in one process | `02_config.md` § Targets, § pytest |
| JS or TS workspaces | one `vitest`, `jest` or `bun` target per package with tests, with `cwd` at the package. Install the packages first | `02_config.md` § Vitest, Jest and Bun |
| a JS package whose own test script must pick the files or load its own config | a `launcher` that ends in `{args}`, such as `["bun", "run", "test:unit", "{args}"]`. The script gets the paths, the reporter and the flags, and the target always runs fresh | `02_config.md` § Vitest, Jest and Bun |
| Go modules and `go.work` | one `go` target per module, with `cwd` at its folder. A shared module `reaches` the modules that import it. Build tags and `-race` go in `GOFLAGS` in `env` | `02_config.md` § TypeScript, Python and Go settings |
| CMake | a `cmake` target. `configure` turns the tests on, `preset` starts from a configure preset, and `args` passes CTest words such as labels | `02_config.md` § CMake |
| .NET | a `dotnet` target whose `project-file` names the solution or one test project | `02_config.md` § .NET |
| any other test command, such as a browser suite or a script | a `command` target, with `junit = true` when it writes a JUnit report, or `per-file` for files that run on their own | `02_config.md` § Commands |

Unity targets are refused for now (FG2040). Leave a Unity project out and say so.

### Databases and services

| When | Write | Read |
|---|---|---|
| Rust tests that need PostgreSQL | `database` on a Rust target and a `[database.<name>]` table, which give each case a fresh copy (Linux with Docker). Mark those cases `#[ignore]` and set `run-ignored = "only"`, so that the plain target skips them | `02_config.md` § A fresh database for each case |
| a pytest suite that runs under pytest-xdist and needs PostgreSQL | `database` and `worker-urls-env` on the `pytest` target, with `split = false`, and a `[database.<name>]` with one shard and no copy hooks. Each xdist worker gets its own server (Linux with Docker) | `02_config.md` § A PostgreSQL server for each pytest-xdist worker |
| a database for any other language | a fresh copy per case is for Rust, a fresh copy per run or per file for a command target, and a server per worker for pytest-xdist. Otherwise let the tests start their containers, as Testcontainers does, or start them in a step, and name the images in `container-images` | `04_reuse.md` § Containers |
| a service, a Compose stack or a database for a `command` target | a resource file in `.fastgate/resources/`, from the nearest recipe. Each test gets its own, and an unchanged test starts none (from 0.5.0) | `18_resources.md` |
| services that other targets need, such as Redis or a queue for `rust` or `pytest` | a `[step.<name>]` that starts them, `needs` on each target that uses them, and `container-images` with every image | `04_reuse.md` § Containers |
| a path in the checkout that a test needs in a variable | `env = { NAME = "{root}/path" }` | `02_config.md` § Targets |
| a variable that the `[env]` table of `.cargo/config.toml` sets for Rust tests | nothing. From 0.3.4 the built-in Rust runner gives it to the tests, as `cargo test` does. Do not copy it into `env`, because the copy wins and drifts from the Cargo config | `02_config.md` § The variables a test sees |
| a variable that fastgate removes and a test needs, such as `SSH_AUTH_SOCK` | `[cache] pass-env` | `02_config.md` § The variables a test sees |

Let each test set up the data it reads, because a step's containers stay up between runs. `04_reuse.md` § Containers says how a step must start them, and when naming the images is safe.

### Shared files and selection

| When | Write | Read |
|---|---|---|
| a folder that several projects read, such as a schema or protos | list the folder under each consumer’s `paths`, or give it a boundary and add that name to each consumer’s `uses` | `02_config.md` § Selection: from changed paths to targets |
| files that every target reads, such as a top lockfile, `.mise.toml` or `fastgate.toml` | a shared boundary that each consumer lists under `uses` | `02_config.md` § Selection: from changed paths to targets |
| files that no test reads: docs, READMEs, CI files | leave unread files outside the boundaries or add narrow `ignore` globs. Markdown and `docs/` are skipped by default. Add a README used by a doctest to `include` | `04_reuse.md` § What counts as a change |
| a target that needs a specific input, even one outside its boundary | `reads` on the target | `02_config.md` § Targets |
| a target whose work another target does too | `covered-by` | `02_config.md` § Targets |
| generated files that Git tracks | give them to the target of the code that uses them, and to the target of their source too when it checks them | `02_config.md` § Selection: from changed paths to targets |
| files that a build or a test writes into the checkout | write them outside it. Else, when no test reads one, git-ignore it and name it in `.fastignore` | `04_reuse.md` § A target runs every time? |
| untracked files that a tool leaves and that are no change | `[selection] ignore-untracked` | `02_config.md` § Other sections |
| a Go or Rust program that reads files outside its package | target `reads` for paths that must select the target. Use `.fastgate/reads.toml` for additional program inputs | `04_reuse.md` § The reads table |

### Slow suites and limits

| When | Write | Read |
|---|---|---|
| a slow or by-name suite: browser, soak, integration against real services | a target with `selection = "opt-in"` in its boundary's file. An explicit boundary or `run --all` includes it. Give it `tier = "heavy"` and a `budget` | `02_config.md` § The project's `.fastgate/` folder |
| a suite that should run on a change but not in the full run | `selection = "affected"` | `02_config.md` § Targets |
| a case slower than 30 s that cannot be made faster | `budget` on the target | `02_config.md` § Time limits; `07_flaky-and-slow.md` |
| a target that can hang outside a case | `timeout` | `02_config.md` § Time limits |
| opt-in suites that must run in a fixed order | a `parts` target | `02_config.md` § Targets |
| a case that cannot pass for now | `.fastgate/skip.toml`, with the user's yes | `02_config.md` § Skip one case until a day |

### Reuse

| When | Write | Read |
|---|---|---|
| a result that depends on the checkout's own path, such as absolute paths in snapshots | `path-independent = false` | `04_reuse.md` § What the worktrees of one repository share |
| a result that depends on what no file shows: the network, a live service, the clock | `cache-inputs = "never"` | `04_reuse.md` § What fastgate does not see |
| a target that can name every file it reads | `cache-inputs = "declared"`, which is a promise | `04_reuse.md` § Declared inputs |

### Lint, format and typecheck

| When | Write | Read |
|---|---|---|
| the project uses Ruff, oxlint, oxfmt, Clippy, rustfmt, mypy, ty or tsc | one unit per tool and scope, with `version`, `follows`, and `root` and `executable` where the tool lives | `02_config.md` § Lint, format and typecheck units |
| TypeScript on fastgate 0.4.2 or later | Check the selected compiler with `fastgate why <unit>`. A `tsc` unit can use Bun 1.5 or newer. To require tsc, set `checker = "tsc"` under `[typescript.typecheck]` | `02_config.md` § TypeScript: bun check or tsc |
| tsc over a `tsconfig.json` with `references` | a unit whose `project-file` names a config without them, because one with them is refused | `02_config.md` § Lint, format and typecheck units |
| any other linter, formatter or check: ESLint, Prettier, `ruff format --check`, `go vet`, golangci-lint, clang-tidy, `dotnet format --verify-no-changes`, a licence or generated-file check | a command unit: a `runner = "command"` target with `rung = "lint"`, `"format"`, `"typecheck"` or `"check"`. `fastgate gate` runs it and reuses its pass. Set `[general] min-version = "0.4.2"`, because older versions stop the gate on it and 0.4.3 reads configs from 0.4.2 on. It does not replace a native unit for a source file FG9016 covers (`03_commands.md` § `fastgate gate`) | `02_config.md` § Lint, format and typecheck units; `12_worked-examples.md` § Command units on the gate's rungs |
| a rung that no unit checks on purpose, such as typecheck in a Go project | `without = ["typecheck"]` under `[gate]`, because `fastgate gate` cannot pass while a rung has no unit (FG9014). A rung that holds any unit, a command unit included, cannot be listed there (FG2013) | `02_config.md` § Lint, format and typecheck units |

## 4. Verify

1. Check the config, its project fragments and the lockfiles against Git's tracked files. `fastgate check` uses the index to find missing paths. Confirm Git tracks every shared config and `.fastignore` file (`02_config.md` § The project's `.fastgate/` folder).
2. Run `fastgate check`. Fix errors before relying on selection. Inspect each warning. A tracked README may be intentional, while a tracked source file outside every boundary may reveal a missing path.
3. Run `fastgate plan` to see the default targets. Use `fastgate plan --explain <path>` for a source file from each project, a shared input, an ignored doc and a forced include. Compare the result with the map from the survey.
4. Compare each CI command with the target or unit that runs it. Match its features, flags and variables. Report any command that stays in CI.
5. Run `fastgate run` to check the default targets. If a failure also occurs under the project's own command, report it as a project failure. Check dependencies and side effects before running opt-in suites, because `fastgate run --all` includes them.
6. Check whether the reviewed declarations match the commit at `HEAD`. Staging alone does not establish reuse. For an uncommitted setup, report the fresh run and leave reuse unverified until the files land.
7. Once committed, repeat the same run to verify reuse. For a target that runs again, inspect `fastgate why <target>`. See `04_reuse.md` § A target runs every time? for the checks to make.
8. Use `fastgate run --changed HEAD` on a known edit to confirm which boundaries it reaches. Compare with `fastgate run <boundary> --changed HEAD` to verify the narrower selection. An ignored-only change can run zero tests.
9. Run `fastgate gate --all` to check the automatic test targets and the configured check units. A lint or typecheck rung with no unit makes it exit 3 (FG9014) until `[gate] without` names that rung.
10. For a large project, try `fastgate run --cache-shadow` to compare fresh results with eligible passes (`04_reuse.md` § How fastgate checks itself).

Report the setup as working only when `fastgate gate --all` exits 0, and name the command.

## 5. Decide, record and ask

`SKILL.md` § When you run this skill says what to decide alone, what to name in your reply and what to ask. A setup adds these.

Choose the workspace split, units for tools the project already pins and which suites to make opt-in.

Name these in your reply too, because each one leaves a check out of the usual run:

- every suite that CI runs on each change and that you made opt-in or `affected`;
- every CI command that no target runs.

Ask the user before you:

- change the project's own code, tests, CI or toolchain pins, such as marking tests `#[ignore]` or pinning an exact Rust release, because that changes how the project works without fastgate;
- add an entry to `.fastgate/skip.toml`.

End the reply with the targets and the boundaries each one covers, every choice you named, every warning that stays with its reason, and the verify commands with their results.
