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

Read the project before you write any config, because a target that misses what CI runs, or a rule that misses what a test reads, gives a green that proves nothing. Work from the files Git tracks, because `fastgate check` reads only those.

```sh
git ls-files | grep -E '(^|/)(Cargo\.toml|package\.json|pnpm-workspace\.yaml|pyproject\.toml|go\.(mod|work)|CMakeLists\.txt|CMakePresets\.json)$|\.(sln|slnx|csproj|fsproj)$'
git ls-files '.github/workflows/*' .gitlab-ci.yml .circleci Jenkinsfile Makefile justfile Taskfile.yml 'scripts/*'
git ls-files '*compose*.y*ml' '*Dockerfile*' '.devcontainer/*'
```

| Look at | What to find | What it decides |
|---|---|---|
| Manifests and workspaces | Cargo's `[workspace]` `members` and `exclude`, and a `[workspace]` below the top one; `workspaces` in `package.json` and `pnpm-workspace.yaml`; `[tool.uv.workspace]`; the `use` lines of `go.work`; the solutions and test projects of .NET | one target per project, and the folder each one owns |
| Lockfiles | `Cargo.lock`, `bun.lock`, `pnpm-lock.yaml`, `package-lock.json`, `yarn.lock`, `uv.lock`, `poetry.lock`, `go.sum`, `packages.lock.json` | each must be tracked. Rust builds with `--locked` (FG6020), and .NET keeps no pass without its lockfile when a version floats |
| Toolchain pins | `rust-toolchain.toml`, `.mise.toml`, `.tool-versions`, `.python-version`, `.nvmrc`, `global.json`, `toolchain` in `go.mod` | Clippy and rustfmt units need one exact Rust release (FG9004). An unpinned tool gives another pass on another machine |
| CI | every step that tests, lints or typechecks: its command, flags, features, variables and `services:` | the targets and units, with their `features`, `args`, `env` and `run-ignored` |
| Task runners | `Makefile`, `justfile`, `Taskfile.yml`, the `scripts` of `package.json`, `scripts/`, `cargo xtask` | the project's own test entry: the variables it sets, the services it starts, the steps before the tests |
| Services | Compose files, Dockerfiles, `.devcontainer`, `services:` in CI, Testcontainers in the dependencies | `database`, a `[step.<name>]`, `container-images` |
| Databases | `migrations/`, `db/migrate/`, `alembic/`, `prisma/`, `.sqlx/`, `DATABASE_URL` in test code, database tests that carry `#[ignore]` | `[database.<name>]` for Rust, containers for the rest |
| Data and fixtures | `fixtures/`, `testdata/`, snapshots, golden files; in tests, paths that leave their own folder: `../`, `CARGO_MANIFEST_DIR`, `include_str!`, `__file__`, `__dirname` | rules, groups, `data-readers`, the reads table |
| Generated files | `build.rs`, `.proto` and OpenAPI generators, `*.gen.*`, `generated/`: tracked, or written by a build or a test | who owns them, and `[cache] exclude` for output no test reads |
| What tests read at run time | variables, the network, the home folder, the clock, the checkout's own path | `env`, `[cache] pass-env`, `path-independent`, `cache-inputs = "never"` |
| Slow or special suites | `#[ignore]`, pytest markers, Go build tags, CTest labels, separate test projects, browser suites | opt-in targets in `.fastgate/targets/`, `tier`, `budget` |

Write down every test, lint and typecheck command that CI runs. Step 4 checks the config against that list.

## 2. Run `fastgate init`

1. Run `fastgate --version`. If it is missing, read `01_install.md` and ask the user before you install it.
2. Run `fastgate init` in the repository's top folder. In a project that already has a `fastgate.toml`, run `fastgate init --print` instead and compare, because `init` replaces no file. `02_config.md` § `fastgate init` says what it writes and what it leaves to you.
3. Read every `# Not covered:` line in the file and in its output. Each one is a decision: add a target, or leave the project out and say why in your reply.
4. Look at each `command` target that `init` made from a JS `test` script. When the script runs one test tool after steps that build or generate, put those steps in a `[step.<name>]` and run the tool's own runner, because a `command` target judges the whole script as one case.
5. When `init` gave a JS workspace root one target, decide whether one target per package serves better, in place of the root's. One per package lets a change run only the packages it reaches.

## 3. Complete the config

Start from the template of the nearest shape, listed under the table in `SKILL.md` § Before you act. Its top comment says what tree it fits. Then work through the rows below that fit the project.

### Rust

| When | Write | Read |
|---|---|---|
| a workspace of many crates | one target for the whole workspace, with no `packages`. A run over a change then runs only the crates the edit reaches, from Cargo's own graph. Give the workspace's files one rule that owns them | `04_reuse.md` § Runs over a change: Rust and Go packages |
| crates that need other settings: features, cases marked `#[ignore]`, a database, variables | one more target for each, with `packages` and those keys. `fastgate plan` adds it whenever a change reaches its crates, so no rule needs to name it. Keep such keys off the whole-workspace target, because most of them make a run over a change run every crate | `02_config.md` § Targets, § Rust targets; `04_reuse.md` § Runs over a change: Rust and Go packages |
| data files that tests of another crate read | `data-readers` on the whole-workspace target | `02_config.md` § Which packages a changed data file runs |
| a nested workspace, or a package the top workspace excludes | a target of its own with `manifest`, which `owns` its folder. Its Clippy unit takes that folder as `root` | `02_config.md` § Targets, § Clippy and rustfmt |
| doctests | keep the default test kinds, which run them. A target that runs doctests counts every file that is not ignored, and a reads table does not narrow it, so give docs and other unread files `ignore` rules | `04_reuse.md` § The reads table |

### Other languages

| When | Write | Read |
|---|---|---|
| several projects in one repository | one target per project, which `owns` its folder and `reaches` the targets of the projects that use it | `02_config.md` § Selection: from changed paths to targets |
| Python with uv or Poetry | a `pytest` target with `cwd` at the folder of its settings. Run `uv sync` or `poetry install` first: fastgate finds `.venv` or `venv` from `cwd` up, asks Poetry for its own, and installs nothing. `paths` runs one part of the suite, `args` takes markers such as `["-m", "not slow"]`, and `split = false` keeps every file in one process | `02_config.md` § Targets, § pytest |
| JS or TS workspaces | one `vitest`, `jest` or `bun` target per package with tests, with `cwd` at the package. Install the packages first | `02_config.md` § Vitest, Jest and Bun |
| Go modules and `go.work` | one `go` target per module, with `cwd` at its folder. A shared module `reaches` the modules that import it. Build tags and `-race` go in `GOFLAGS` in `env` | `02_config.md` § TypeScript, Python and Go settings |
| CMake | a `cmake` target. `configure` turns the tests on, `preset` starts from a configure preset, and `args` passes CTest words such as labels | `02_config.md` § CMake |
| .NET | a `dotnet` target whose `project-file` names the solution or one test project | `02_config.md` § .NET |
| any other test command, such as a browser suite or a script | a `command` target, with `junit = true` when it writes a JUnit report, or `per-file` for files that run on their own | `02_config.md` § Commands |

Unity targets are refused for now (FG2040). Leave a Unity project out and say so.

### Databases and services

| When | Write | Read |
|---|---|---|
| Rust tests that need PostgreSQL | `database` on a Rust target and a `[database.<name>]` table, which give each case a fresh copy (Linux with Docker). Mark those cases `#[ignore]` and set `run-ignored = "only"`, so that the plain target skips them | `02_config.md` § A fresh database for each case |
| a database for any other language | the fresh copy per case is for Rust alone. Let the tests start their containers, as Testcontainers does, or start them in a step, and name the images in `container-images` | `04_reuse.md` § Containers |
| services that tests need, such as Redis or a queue | a `[step.<name>]` that starts them, `needs` on each target that uses them, and `container-images` with every image | `04_reuse.md` § Containers |
| a path in the checkout that a test needs in a variable | `env = { NAME = "{root}/path" }` | `02_config.md` § Targets |
| a variable that fastgate removes and a test needs, such as `SSH_AUTH_SOCK` | `[cache] pass-env` | `02_config.md` § The variables a test sees |

Let each test set up the data it reads, because a step's containers stay up between runs. `04_reuse.md` § Containers says how a step must start them, and when naming the images is safe.

### Shared files and selection

| When | Write | Read |
|---|---|---|
| a folder that several projects read, such as a schema or protos | a group whose `reaches` names the readers, and a rule that gives the folder to it | `02_config.md` § Selection: from changed paths to targets |
| files that every target reads, such as a top lockfile, `.mise.toml` or `fastgate.toml` | a group with `reaches = ["@default"]` | `02_config.md` § Selection: from changed paths to targets |
| files that no test reads: docs, READMEs, CI files | a rule with `ignore = true`, after the rules that own code. A change to only these runs nothing, and they leave every key. A README that a doctest includes is read, so leave it to its crate | `04_reuse.md` § What counts as a change |
| a target that must run when a path changes, whoever owns it | `reads` on the target | `02_config.md` § Targets |
| a target whose work another target does too | `covered-by` | `02_config.md` § Targets |
| generated files that Git tracks | give them to the target of the code that uses them, and to the target of their source too when it checks them | `02_config.md` § Selection: from changed paths to targets |
| files that a build or a test writes into the checkout | write them outside it. Else, when no test reads one, git-ignore it and name it in `[cache] exclude` | `04_reuse.md` § A target runs every time? |
| untracked files that a tool leaves and that are no change | `[selection] ignore-untracked` | `02_config.md` § Other sections |
| a Go target, or a Rust target that runs no doctests, that should keep its pass after edits to files its tests do not read | the reads table, `.fastgate/reads.toml`. Leave out a `[rust]` section while the workspace's targets run doctests, because it narrows none of them and `fastgate check` warns (FG4016) | `04_reuse.md` § The reads table |

### Slow suites and limits

| When | Write | Read |
|---|---|---|
| a slow or by-name suite: browser, soak, integration against real services | a target in `.fastgate/targets/<name>.toml`, which runs only by name there. Give it `tier = "heavy"` and a `budget` | `02_config.md` § The project's `.fastgate/` folder |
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
| tsc over a `tsconfig.json` with `references` | a unit whose `project-file` names a config without them, because one with them is refused | `02_config.md` § Lint, format and typecheck units |
| any other linter or formatter: ESLint, Prettier, `ruff format`, `go vet`, golangci-lint, clang-tidy, `dotnet format` | no unit runs it. Run it from the project's own gate script under `fastgate queue exec` | `09_wiring.md` |

## 4. Verify

1. `git add` the config, the `.fastgate/` folder and every lockfile.
2. Run `fastgate check` until it exits 0 with no warning. A warning you cannot fix stays only with its reason in your reply. Read its hints too: `<manifest> has tests and no target covers it` names a project you missed.
3. Run `fastgate plan`, and check that it lists every default target. Run `fastgate plan --explain <path>` for a source file of each project, a shared data file and a doc page, and check that each takes the rule you meant.
4. Hold the CI list from the survey against the config. For each command, name the target or unit that runs it, with the same features, flags and variables. Add a target for a command that none runs, or say in your reply that CI keeps it.
5. Run `fastgate run`. Fix what the config causes: a tool that does not start (FG6024), a missing variable or service. When a test also fails under the project's own command, it is the project's failure, not the config's. Report it, and do not hide it.
6. Run `fastgate run` again. It must say `reused from the last pass, nothing ran`. For each target that ran, run `fastgate why <target>` and fix the cause, as `04_reuse.md` § A target runs every time? says.
7. Edit a doc page that no test reads, and run `fastgate run`. Every target must be reused. Undo the edit. A target that ran needs an `ignore` rule for that file, or it reads the file.
8. Edit one source file of one project, and run `fastgate run --changed HEAD`. Only its target and the targets it reaches must run. Undo the edit.
9. Run `fastgate gate --all`. The new `fastgate.toml` makes every unit check its whole scope, so a lint or format unit can fail on files nobody changed. When CI runs the same tool, match the unit's `args` and version to CI's. When CI does not run it, ask the user before you format or fix the project's files, or leave the unit out.
10. Before you trust reuse on a large project, run `fastgate run --cache-shadow` once: it runs every target fresh and reports where reuse would have disagreed (`04_reuse.md` § How fastgate checks itself).

Report the setup as working only when `fastgate gate --all` exits 0, and name the command.

## 5. Decide, record and ask

`SKILL.md` § When you run this skill says what to decide alone, what to name in your reply and what to ask. A setup adds these.

Decide these yourself: the targets and their names, how to split a workspace, `owns`, `reaches`, groups and rule order, `ignore` rules for files no test reads, units for tools the project already pins, and moving a suite apart into `.fastgate/targets/`.

Name these in your reply too, because each one leaves a check out of the usual run:

- every suite that CI runs on each change and that you made opt-in or `affected`;
- every CI command that no target runs.

Ask the user before you:

- change the project's own code, tests, CI or toolchain pins, such as marking tests `#[ignore]` or pinning an exact Rust release, because that changes how the project works without fastgate;
- add an entry to `.fastgate/skip.toml`.

End the reply with the targets and the project each one covers, every choice you named, every warning that stays with its reason, and the verify commands with their results.
