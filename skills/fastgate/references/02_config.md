# Write and adapt fastgate.toml

`fastgate.toml` names the targets (the checks fastgate can run), the groups, and the ordered `[[rule]]` list that gives each changed path an owner. Start from what `fastgate init` writes, then change it with the facts below. `templates/monorepo/fastgate.toml` shows the units, groups and rules that `init` does not write. `fastgate config explain <key>` gives any key's meaning, type and default from the installed program, and `fastgate config explain <target> <key>` shows which file and table won a setting for one target and what lost.

## Contents

- Where the config lives
- Targets
- Selection: from changed paths to targets
- Lint, format and typecheck units
- Budgets and tiers
- Rust targets
- TypeScript, Python and Go settings
- What fastgate never sets
- `fastgate check`
- `fastgate init`
- Other sections

## Where the config lives

`fastgate.toml` sits at the project root. fastgate finds it by walking up from the current folder to the checkout root, and every path in it is relative to that root. Values come in layers, lowest first:

1. built-in defaults;
2. the global config, `fastgate.toml` in the fastgate home, for one machine;
3. the project file and the files `general.include` merges into it;
4. `fastgate.extra.json` beside it, for options a tool writes;
5. `fastgate.local.toml` beside it, for one person's settings in one checkout. Git must ignore it (FG2026);
6. `FASTGATE_*` variables, such as `FASTGATE_BUDGET`;
7. command-line flags, such as `--budget` and repeatable `--set <key>=<value>` (new names only; later overrides win; `--budget 5s` is identical to `--set test.budget=5s`; target overrides accept `budget`, `threads` and `timeout` of an existing target; disallowed or malformed values fail with `FG2038`).

When several layers and wide tables set the same option (such as `threads` or `budget`), fastgate joins them per file:

1. A target's own `[target.<name>]` key beats every wide table in every file; between two files that name the target, the higher file wins.
2. Within one file, the narrowest wide table wins: category (`[test]`, also spelled `[testing]`, `[lint]`, `[format]`, `[typecheck]`), then language (`[rust]`, `[typescript]`, `[python]`, `[go]`), then language-and-category (`[rust.test]`, `[python.lint]`, `[go.test]`).
3. Across files, the highest file that sets the option anywhere wins, even through a wider table (for example `[test] threads` in `fastgate.local.toml` beats `[rust.test] threads` in `fastgate.toml`). Wide `threads` is a ceiling for Rust and Go test targets and for the units whose tool has a thread setting. It never raises what the queue grants and never applies to `command` targets. `[rust] threads` caps Clippy units (`-j`) too unless `[rust.lint] threads` or `[rust.typecheck] threads` overrides it.
4. Set `[general] min-version = "0.1.214"` in `fastgate.toml` to stop older fastgate binaries with `FG2035` before reading newer keys. Old table names (`[project]`, `[defaults]`, `[rust.test-profile]`, global `[builds]`, global `[cache]` retention) still load with one `FG2033` warning each; setting both old and new names in the same project file is `FG2034`. Run `fastgate config migrate` (`--dry-run`, `--check`, or `--global`) to rewrite old keys into the new tables in place while keeping comments. It replaces each file atomically and does not preserve extended attributes.

`fastgate config show` prints every value set, with the file, line and column it came from. `fastgate config explain <target> <key>` prints the winning value, every losing layer or table, and whether the setting enters the pass key or build group. `fastgate config schema` prints the JSON Schema of `fastgate.toml`. `fastgate run --json` includes each target's effective `settings` record (and winning sources) and any `--set` overrides passed to the run.


## Targets

A target is `[target.<name>]`. Its `runner` says how it runs.

| `runner` | Runs | Keys you usually set |
|---|---|---|
| `rust` | Cargo tests with the built-in `fastgate` runner | `packages` (as `cargo test -p` takes them), `manifest` (default `Cargo.toml`), `features`, `filter` (case name substring), `run-ignored`, `database` (a fresh test database for each case), `case-wrap` (native case command prefix) |
| `go` | `go test` over `packages` (default `["./..."]`), each top-level test, example and fuzz target judged on its own | `packages`, `cwd`, `trimpath` |
| `pytest` | the project's own pytest, with its settings, in groups of test files side by side | `cwd`, `paths` (default: what pytest is configured to collect), `args`, `executable` (default: the project's environment, then the active one), `split = false` for one process |
| `cmake` | a CMake project's CTest tests, after a build in a folder of fastgate's own, each test judged on its own | `source` (the folder of the top `CMakeLists.txt`), `preset`, `profile` (the build type), `configure` (words for the configure call), `args` (words for CTest, such as `["-LE", "slow"]`) |
| `vitest`, `jest`, `bun` | the project's own installed tool, once, with each case read from its report | `cwd`, `paths` (files or folders, default all), `args`, `threads`, `isolate` (Bun) |
| `dotnet` | `dotnet test`, once over one solution or project, with each test read from the reports | `project-file` (default: the one solution or project in `cwd`), `profile` (the configuration), `args`, `threads`, `cwd` |
| `command` | one command or one launch per tracked test file, with optional JUnit reports | `command` or `per-file`, `junit`, `cwd`, `env`, `threads` |
| `parts` | named opt-in leaf targets in a fixed order, as one target | `parts` |
| `ruff`, `oxlint`, `oxfmt`, `clippy`, `rustfmt`, `mypy`, `ty`, `tsc` | a lint, format or typecheck unit | see the units section below |

When CTest lists no test, the target fails. A project often builds its tests only when an option is on, so turn it on: `configure = ["-DSHOP_BUILD_TESTS=ON"]`.

CTest tests run side by side. One that fails beside others and passes alone gives a warning (FG6016) and no stored pass, and later runs keep it apart from the others. Set `RESOURCE_LOCK` or `RUN_SERIAL` on such tests in CMake.

For `vitest`, `jest` and `bun`, fastgate installs nothing, so install the packages first. It sets the reporter, the worker count and the snapshot mode itself, and refuses those flags in `args`. Snapshots behave as on CI: a missing one fails, and so does a Vitest file with an obsolete one. Update them with the tool itself. Vitest needs version 3 or newer and Jest 29 or newer; run an older one with `command`. A test that skips itself is counted in the verdict line, as in `2 skipped`, and does not fail the target. A forgotten `.only` fails in Vitest and Bun. Jest has no switch for it, so there only the count of skipped tests shows it.

For `dotnet`, fastgate sets the report, the width and the configuration itself, and refuses those flags in `args`, with `--filter`, `--no-build` and `--no-restore`. A case is `<project> <class>.<test>`, with `[<framework>]` after a project whose tests ran on several. `--case` still runs the whole suite and judges that case alone. Under Microsoft.Testing.Platform, which `global.json` turns on from SDK 10, every test project needs xunit v3 or the package `Microsoft.Testing.Extensions.TrxReport`; else the target is one case, judged by its exit code, and a warning says so. A floating package version without `packages.lock.json` never reuses a pass.

With `junit = true`, fastgate names a fresh report for each launch. It passes the path in `FASTGATE_JUNIT` and in place of `{junit}` in the command's arguments.

Use `per-file` for independently runnable test files. Supply either `command` or `per-file`.

```toml
[target.frontend]
runner = "command"
per-file = { files = ["apps/web/**/*.test.ts"], command = ["bun", "test", "{file}"] }
env = { BUN_RUNTIME_TRANSPILER_CACHE_PATH = "0" }
```

Fastgate matches `files` against tracked paths relative to the project root. Each file's path relative to that root is its case ID. Put `{file}` in a separate argument after the program so fastgate can substitute the path directly. With JUnit enabled, fastgate merges the reports by file.

Keys every test target can take:

| Key | Meaning |
|---|---|
| `description` | what the target checks |
| `owns` | globs of paths this target owns; they become a rule after every `[[rule]]` |
| `reaches` | targets or groups this target's own changes reach too |
| `reads` | globs that select this target whatever their owner, even an ignored path |
| `covered-by` | targets that run this one's work too; when one is selected, this one is skipped |
| `selection` | `default` (in the full run and selected by changes), `affected` (selected by changes only), `opt-in` (by name only) |
| `tier`, `budget`, `timeout` | see Budgets and tiers |
| `needs` | steps that run before this target, once per run |
| `env` | variables set for every child of the target. In a value, `{root}` becomes the absolute path of the checkout that runs, so one config serves every worktree: `env = { TZDIR = "{root}/testdata/zoneinfo" }`. Only `{root}` is replaced, and any other word in braces stays as written. A step's `env` does the same. The pass key keeps the written text, so worktrees with the same files share a pass |
| `cache-inputs` | `"auto"`, the default: the whole checkout decides, so an unchanged project answers from its last pass and any edit runs the target again. `"never"`: the target always runs. `"declared"`: a promise that the rules name every checkout input, so an edit elsewhere keeps the pass. A Rust target's packages then count as named too (`03_commands.md`). On a `tsc`, `mypy` or `ty` unit, `"never"` makes it always run, and `"declared"` acts like `"auto"`. See `04_cache.md` |
| `path-independent` | Whether a pass made in one checkout serves the other worktrees of the repository. Default `true`. Set `false` when the checkout's own path can change the result; the target then reuses only passes of its own checkout |

`fastgate check` refuses a key the target's runner does not read (FG6002).

## Selection: from changed paths to targets

fastgate takes every path changed since a base, committed, staged, unstaged and untracked, and picks the targets they reach. `fastgate help selection` is the full rule. In short:

1. A target whose `reads` match a path is selected, even when a rule ignores the path.
2. The path takes the first `[[rule]]` whose `paths` match it and whose `except` does not, like a shell `case`. A rule has `owner = "<target or group>"` or `ignore = true`, never both.
3. Each target's `owns` adds a rule after all the `[[rule]]` entries. Two targets' `owns` on one path is an error (FG4005).
4. An owner that is a target is selected, and fastgate follows its `reaches`. A group either `reaches` names, followed the same way, or `selects` targets directly. `@default` means every default target.
5. A path no rule matches selects every default target, because fastgate cannot tell what reads it.
6. If every changed path is ignored, nothing runs and that is a pass. If no path changed, `fastgate run --changed` exits 3 (FG6026), because a run that checked nothing cannot pass.

Globs are relative to the project root. `*` stays inside one folder, and `**` is a whole path component, so `**/*.md` matches Markdown at any depth.

`fastgate plan --explain <path>` shows the rule one path takes, the other rules it matches and the targets that read it. `fastgate why <target> --changed <ref>` explains one target.

Order the rules from narrow to broad, because the first match wins. The template puts shared files (the config, lockfiles at the root, the toolchain file) in a group that `reaches = ["@default"]`, and documentation in an `ignore` rule.

## Lint, format and typecheck units

A unit is a target whose `runner` is a tool:

| `runner` | `rung` |
|---|---|
| `ruff`, `oxlint` | `lint` |
| `clippy` | `lint` or `typecheck` |
| `oxfmt`, `rustfmt` | `format` |
| `mypy`, `ty`, `tsc` | `typecheck` |

- `rung` must match the tool, or `fastgate check` fails with FG9008.
- `follows` names the test targets or groups whose selection selects the unit. A unit can also be selected by its own `reads`. A rule never owns a unit, and no `reaches` or `selects` names one (FG9009), because the test plan is made without the units. A default unit with neither `follows` nor `reads` is refused, because no change could select it.
- `version` is the exact version the project accepts. fastgate reads the tool's own version before each run, and a different one stops the unit with FG9003. Read the installed version with `<tool> --version` and copy it.
- The tool is `executable` (a path that ends in the tool's name, relative to the unit's `root`), or the tool's name on `PATH`. `launcher` puts a wrapper before it, such as `["uv", "run"]` or `["bun", "run"]`.
- `root` is the unit's working folder, relative to the project root. `paths` limits the files or folders it checks. `project-file` names the TypeScript config for `tsc`; without it tsc takes the nearest `tsconfig.json` from `root` up. Only that config and those it `extends` must be readable, so a broken one elsewhere stops nothing. A project with `references` is refused.
- File-based lint and format check changed files. A change to `fastgate.toml` checks the unit’s whole scope. A change to a tool’s own config checks the unit’s whole scope. rustfmt scopes config changes to the affected files. Typecheck and Clippy run the selected units in full.

Rust units use the exact Rustup release in the nearest `rust-toolchain.toml`. Install the `clippy` and `rustfmt` components. Clippy requires Rust 1.97 or newer and a committed Cargo lockfile. Read its version with `cargo clippy --version` and rustfmt's with `rustfmt --version`. Set `version` to the version before the build hash.

A Clippy unit at the Cargo workspace root checks every workspace package by default. A unit rooted at a member checks that member. Use `--package=<name>` in `args` to choose packages explicitly. Cargo dependency changes select their consumers in the test, lint and typecheck rungs. You can also pass `--features=<list>`, `--all-features` or `--no-default-features`. Clippy passes `--all-targets` and `--no-deps` by default; change them in `fastgate.toml` (or an include) under `[rust]`, `[rust.lint]`, or `[rust.typecheck]` (`all-targets`, `no-deps`), and cap Clippy's `-j` with `threads`. Configure the same tool, root, version, arguments, and Clippy scope flags on lint and typecheck. When lint and typecheck run in the same gate, typecheck can reuse the fresh lint result for an identical invocation if its watched inputs still match; when `[rust.lint]` and `[rust.typecheck]` set different `all-targets` or `no-deps` values, typecheck cannot reuse lint's result and `fastgate check` reports it. Cargo build artifacts are kept in a checkout-specific folder under the project’s lint cache. Clippy config discovery follows the selected package roots, local path dependencies, and `CLIPPY_CONF_DIR`. Cargo config imports count as inputs. Fastgate enforces warning denial from the report when Cargo exits successfully with warnings in JSON mode.

rustfmt checks selected Git Rust files. The effective `rustfmt.toml` can set the edition. Otherwise fastgate uses the configured edition, the Cargo target edition, or the package edition for files that are outside a Cargo target. For a Rust file outside a package, set `args = ["--edition=2024"]` with its actual edition. An edit to a formatter config or package manifest checks the files that use it. Declared formatter verdicts also bind the selected file set.

Format the whole project once before the first `fastgate gate`, because a change to `fastgate.toml` makes a format unit check every file in its scope.

A `command` target with `rung = "lint"` or `"typecheck"` loads, but `fastgate gate` and `fastgate lint` count only units. Run other linters from the project's own gate (`09_wiring.md`).

## Budgets and tiers

Each test case is judged on its own time against its target's `budget`. A target that reports cases (a `rust`, `go`, `pytest` or `cmake` target, or a `command` target with `per-file` or `junit = true`) takes `[rust.test] budget` or `[go.test] budget` when set, otherwise `[test] budget`, `30s` unless set, in the `fast` tier. In the `heavy` tier such a target sets its own `budget`, and FG6003 stops it without one. A case over its budget fails the run with FG6011, and the runner stops a case at three times its budget. Durations are whole numbers with `h`, `m`, `s` and `ms`, largest first, such as `1m30s`. `timeout` (default `60m`) is a separate backstop for a process that hangs outside any one case.

A whole-command target without `junit`, and a `parts` target, run as one case and get no budget unless they set one, so only `timeout` limits them. Set `budget` to judge the whole command's time, or turn on `junit` so each case is judged.

## Rust targets

- Commit `Cargo.lock`, as step 4 of `SKILL.md` § Adopt fastgate in a repository says. When a Rust target stops with exit 3 and a hint to run `mise install`, read the target's log first, because a missing lockfile shows only there.
- The built-in runner applies `case-wrap` only to native test cases. The command receives the test executable and its arguments.
- `database = "<name>"` gives each native case its own fresh copy of the `[database.<name>]` (Linux, with Docker):

  ```toml
  [target.store-db]
  runner = "rust"
  packages = ["store"]
  run-ignored = "only"          # the database cases carry #[ignore], so plain `cargo test` skips them
  database = "store"

  [database.store]
  image = "postgres:18"
  schemas = ["test_store"]
  inputs = ["migrations/*.sql"]
  build-template = ["sh", "scripts/migrate.sh"]
  env = { TEST_DATABASE_URL = "{url}" }
  ```

  The run opens one session for the target, when its first case starts, and closes it after the last one. Cases run side by side, as those of any Rust target do. Each may hold up to 16 connections, and when the server has no more to give, the next case waits. The key takes no `case-wrap`, no `wrap` that opens a session, and no `doc = true`. Doctests and the build see no database. Put a variable that only these cases need in the `env` of `[database.<name>]`, not of the target, and name no `lib` or `test`: then this target and the package's plain one come from one Cargo build, else the package is built twice. A template that does not build, or a copy that cannot be made or dropped, ends the run with exit 3.
- A target with `database` keeps and reuses its pass like any other. The pass also rests on the image's content, the template's `inputs`, the files that `build-template` and the hooks name, and the rest of the `[database.<name>]` table. An image that Docker does not hold, or no answer from Docker, makes the target run.
- `fastgate plan` can add Rust targets from Cargo metadata that the rules miss.
- A run's Rust targets that agree on folder, wrapper, `env`, `needs`, manifest, `target-dir` and `profile`, and that each name `packages`, build with one `cargo test --no-run` for every package they declare, so Cargo compiles each crate once. Each target's `features` go to that call as `package/feature`, so they turn on in its own package, and in others only where that package's feature table carries them (`bx = ["a/y"]`); its tests then see the features Cargo unifies across the call, as one workspace `cargo test` with those features does. A target with `features` joins only when it names one package by its name, every feature is that package's own, and every other target that names that package asks the same features of it; otherwise it builds alone. A target whose own package fails to compile in a call that carries other targets' features builds alone, so another target's feature never fails it. The call selects every target kind a member names (`lib`, `bins`, `tests`, `test`), and each target runs only its own tests. When that would build a test some member does not run, the members that name the same kinds share a call instead. Targets that name no kinds group only with each other. Each target keeps its own verdict, and its `--json` report row says `"rust_build": "group"`; the build counts once in the run's `build_ms`, on the target that ran it. A run that selects one such target takes the group's build when the build folder already holds one, so a small edit after a run of the group compiles only what changed. In any other folder it builds the target alone (`"alone"`), with its own features. `[rust.test] one-target` fixes that: `"group"` always builds the group, and `"alone"` never does. The default is `"auto"`. The two builds can turn on other features, so each keeps its own pass. A run that builds the group for certain reuses only a pass of the group. A run of one target under `"auto"` reuses one that it made alone, or one of the group that the same checkout made. A failure in either build ends the passes of both for the same files. `[rust.test] build-once = false` gives every target its own Cargo call.
- A Git-scoped run of a Rust target that names no `packages` runs only the packages the edit reaches. When the build folder already holds the target's whole build, Cargo is asked for all of it again and compiles only what changed, with the features a full run has (`"rust_build": "whole"`). In any other folder it builds only those packages, with their own features (`"alone"`).
- Linked Git worktrees take turns on Cargo build folders in fastgate's home, called build lanes, so a new worktree compiles no outside crate again (Linux, Cargo 1.100 or later). `[rust.test] share-builds` says which checkouts do:
  - `"auto"`, the default: every linked worktree. The main checkout, a separate clone and a project without Git build in their own `target/`, because that folder is warm and your editor uses it too.
  - `true`: every checkout. A run that cannot share warns with FG6035.
  - `false`: none. `--set rust.test.share-builds=false` turns it off for one run.
- Plain `cargo` in a worktree never uses a lane. It builds in the worktree's own `target/`, so the first plain build there compiles everything. A run in a lane still puts the finished programs in that `target/`.
- The report row of a run in a lane says `"build_placement": "lane"` and names the lane. A run that cannot share safely builds in its checkout's own `target/`. `build_placement_reason` in its `--json` report says why, and under `"auto"` nothing else does. A row in RAM has no reason: repeat the run with `--set rust.test.share-builds=true` to read it. Reasons are for example a path crate outside the workspace, a compiler or wrapper of your own (`RUSTC`, `build.rustc`, `RUSTC_WRAPPER`), a toolchain named by its path, or a variable that holds the checkout's path. `fastgate gate` waits for no lane and always builds outside them. A lane comes before a RAM build folder.
- Each lane keeps to one set of project variables (Cargo's `[env]` and the targets' `env`) and one set of programs on `PATH`. A checkout that has another value, or another program under the same name, gets another lane. Other variables of your terminal are trusted as Cargo trusts them in one checkout: a build script that reads one must declare it with `rerun-if-env-changed`.
- A project has at most 4 lanes. When every lane that fits is busy, the run waits before it joins the queue, as long as the longest first fill of a lane took, or up to 15 minutes while none is filled. Then it fills one more lane if the machine has free cores for it. With 4 lanes it goes on waiting, up to 15 minutes in all, and then builds in its own folder. The target's `timeout` covers this wait and the one in the queue together. Under `"auto"` the wait for a lane takes at most half of it, so the run can still start in its own folder. A run that waits for a lane is not in `fastgate queue`: its output names the run that holds the lane, and Ctrl-C ends the wait.
- Rust test builds default to `[rust.test.profile] debug = 0` (debug info off for own crates and dependencies alike; targets with an explicit `profile` are untouched). The first run after upgrading rebuilds test binaries and misses previously stored Rust passes once. With `debug = 0`, a failing test's panic still prints its own file and line, while backtrace frames have no line numbers; turn them on for one run with `--set rust.test.profile.debug=project` or `--set rust.test.profile.debug=line-tables-only`, or keep the project's Cargo setting permanently with `[rust.test.profile] debug = "project"` (or an explicit level such as `debug = "line-tables-only"` or `debug = 2`) in `fastgate.toml` or `fastgate.local.toml`.
- Three profile tables override Cargo's default test profile without editing `Cargo.toml` or touching `build-override`:
  - `[rust.test.profile]` takes `opt-level`, `debug`, `incremental`, `codegen-units`, and `split-debuginfo`. `debug` and `split-debuginfo` reach every crate (own crates, dependencies, and named project tables); `opt-level` and `codegen-units` reach only non-proc-macro workspace crates whose level the project did not name (Cargo cannot separate a crate's `build.rs` from its own package table, so an own-crate override applies to that crate's `build.rs` too); `incremental` (`true`/`false`) also sets `CARGO_INCREMENTAL` for the Cargo call unless the target's own `env` sets it.
  - `[rust.test.profile.dependencies]` takes `opt-level`, `debug`, `codegen-units`, and `split-debuginfo` for every non-build, non-proc-macro dependency outside the workspace (generated per crate, never `"*"`, so build scripts and proc macros keep `build-override`).
  - `[rust.test.profile.package.<name>]` takes the same four keys for one named crate (reusing any longer Cargo selector such as `name:version` and disambiguating multi-version crates). Unknown crate names in `fastgate.toml`, includes, `fastgate.extra.json`, `fastgate.local.toml`, or `--set` fail with `FG2039`; unknown crates in the global file are ignored.
  - Setting any key in these tables to `"project"` removes lower-layer and built-in overrides so Cargo uses the project's own setting (with no `--config` when nothing remains). Settings that can change test verdicts or compiled code (`debug-assertions`, `overflow-checks`, `panic`, `lto`, `rpath`, `strip`, `features`, `cfg`, `build-override`, `release`, `bench`, `lints`, `run-ignored`) are refused under every `[rust]` table with `FG2037`.
- Cargo controls its output directory by default. Set a positive `[ram] budget` in the global config to let fastgate build Rust test targets in RAM, in one folder per checkout on `/tmp`, or on `/dev/shm` when `/tmp` is not tmpfs. An explicit `target-dir`, a custom Cargo output setting, or a run that borrows an enclosing lease, such as one inside `fastgate queue exec`, keeps Cargo's original placement. Cargo keeps native and WASM output in their respective target profiles.
  - All targets of one run build in the RAM folder, or none do. The report gives each target's `build_placement`, and `build_placement_reason` when it is `disk`. While one run holds a checkout's RAM folder, a second run of that checkout builds on disk.
  - The test rung of `fastgate gate` builds in RAM too. Its files count against the gate's memory, so a gate with little memory runs fewer compilers and tests at once. Clippy always builds on disk.
  - The budget is for the kept build files, not for the compilers, so a run may hold more memory than the budget. fastgate reserves what the folder is expected to grow by: up to 4 GiB for a checkout it has not measured since the last boot, and later a quarter of the folder's size, at least 256 MiB. A build can pass its reservation and, until its run ends, the budget. The run then empties its own folder if that alone is over the budget, and the checkout builds on disk until the next boot or a larger budget. Otherwise the oldest idle folders make room.
  - A build that fails because the RAM filesystem is full ends with exit 3, never as a failed test.
  - On a machine with swap, RAM builds also need `systemctl --user set-property app.slice MemorySwapMax=0`, because kept files outlive their run and could be swapped out. That setting keeps all of the user's programs out of swap, so ask the machine's owner first.

## TypeScript, Python and Go settings

These keys change only speed. Each default is what fastgate always did. They may stand in the global file, the project file, `fastgate.local.toml` or `--set`.

| Key | Default | What it does when set |
|---|---|---|
| `[python.typecheck.mypy] incremental` | `false` | mypy keeps its cache between runs, in fastgate's home (`--incremental --cache-dir`), in place of `--no-incremental` and a null cache |
| `threads` in `[lint]`, `[format]`, `[typecheck]`, `[typescript]`, `[python]`, `[typescript.lint]`, `[typescript.format]`, `[typescript.typecheck]`, `[python.lint]`, `[python.typecheck]` | none | a ceiling on the tool's threads: oxlint and oxfmt `--threads`, tsc `--checkers`, Ruff `RAYON_NUM_THREADS`, ty `TY_MAX_PARALLELISM`, Clippy `-j`. mypy and rustfmt have no thread setting |

- mypy's cache lives in a folder of the unit's own under `cache/<project>/lint` in the fastgate home, so a check never writes into the tree. fastgate empties it after a run it could not judge, and when the unit or one of mypy's config files changes. The next run then checks every module again. It also keeps no cache from a run that ends in the same second as an edit, because mypy could miss the next edit.
- mypy tells a changed file by its size and its time in whole seconds. Leave the cache off where a tool writes files with old times, such as `cp -p` or `rsync -t`.
- The unit's line, the gate's line for a passed unit and the `cached` field in `--json` say how many modules came from the cache, the standard library's among them.
- `gate --no-cache` and `typecheck --no-cache` turn the cache off for one run.
- `go` runs one `go test` per target and lets Go answer an unchanged package from its saved result. The report says `cached by Go` and counts those packages in `cached_by_go`. Each such case keeps the time of the run that Go saved, and the history does not count it again.
- A Go package runs again each time when its tests can read a file that Go does not see them read: its code can start other programs (`os/exec`), load plug-ins, call C or the system directly, or names a path outside the module. The target's log says why. In a run with `--changed` it can rest when the change holds only Go source (`04_cache.md`). A package also runs again when its saved time is over the budget.
- Go saves a pass although an input changed while the tests ran. fastgate compares the files that Git lists before and after, and the next run then answers no package from a saved result.
- Go cannot see a change to a file outside the module that a test opens by an absolute path, and fastgate cannot either. `--no-cache` and `--case` always run the tests for real. So does a target with `wrap`, or one whose `GOFLAGS` has `-count`, `-exec` or `-coverprofile`.
- A Go target runs all its cases, so `-run` and `-skip` in `GOFLAGS` have no effect, and fastgate warns. Use `--filter` or `--case`.
- Go links test programs in `cache/<project>/go-tmp` in the fastgate home. A `GOTMPDIR` set in the target or the environment wins.
- Go can reuse an old build after a header outside a package's folder changes, when the package has cgo or assembly. After an edit to such a header, run with `--no-cache`, which compiles every package of such a target again.
- `[typescript]` covers JavaScript too. `[typescript.test]` and `[python.test]` are reserved and take no key yet. None of these keys adds an argument or a variable to a `command` target.

## What fastgate never sets

No key changes which code is checked or what a failure means. These belong to the project's own files. A language table refuses one with `FG2037`, or with an unknown-key error.

- **Rust:** `debug-assertions`, `overflow-checks`, `panic`, `lto`, `rpath`, `strip`, features, `--cfg`, the edition, the target triple, CPU and target features, `build-override`, the release, bench and custom profiles, lint levels, and what `#[ignore]` means.
- **TypeScript and JavaScript:** every `strict` flag, `skipLibCheck`, `noCheck`, `lib`, `target`, `module`, module resolution, `types` and source maps; oxlint rules, categories and ignore patterns; oxfmt style.
- **Python:** Ruff's `select`, `ignore`, line length, target version and per-file ignores; mypy's and ty's strictness, `ignore_missing_imports`, plugins and the Python version.
- **Go:** `-race`, `-short`, `-tags`, `-vet`, `-cover`, `-shuffle`, `-timeout`, `CGO_ENABLED` and `GOFLAGS`. `trimpath` is the target's own key, because it changes what `runtime.Caller` returns, and `fastgate check` names the targets it is on for.

In check mode no tool gets a flag that writes: Ruff has `--no-fix --no-fix-only`, oxfmt and rustfmt have `--check`, tsc has `--noEmit`, and oxlint and Clippy run without `--fix`. Only an explicit fix command edits files.

## `fastgate check`

`fastgate check` reads the config through the same loader every command uses and checks every key, type, value, name and glob. Then it measures the rules against the files Git tracks.

| Exit | Meaning |
|---|---|
| 0 | no error; warnings are allowed |
| 2 | a config error, or a project outside a Git work tree |
| 3 | a check could not run, such as Git failing |

Errors carry the file, line and column of the bad value. Fix every warning before you trust selection, because each one means a run does more than it needs to, or never fires:

| Code | Warning | Fix |
|---|---|---|
| FG4010 | a rule matches no tracked file | fix its globs, or delete it |
| FG4011 | a rule matches tracked files but never wins | an earlier rule takes them; reorder or narrow |
| FG4012 | the config has `[[rule]]`s and a tracked file matches none, so a change to it runs every default target | give it an owner, or an `ignore` rule |
| FG4013 | an owner reaches no target a change can select | point its `reaches` at a default or affected target |
| FG4014 | a `reads` glob matches no tracked file | fix the glob |

`fastgate check` reads only tracked files, so `git add` new files before you run it (step 4 of `SKILL.md` § Adopt fastgate in a repository).

It also prints hints, which are advice and no fault: a project with tests that no target covers, and, in a config with no `[[rule]]`, how many files run every default target.

## `fastgate init`

`fastgate init` writes the smallest `fastgate.toml` that runs the project's tests, in the current folder, and checks it. It reads the files Git lists and their manifests, and starts no project tool. It never replaces a file (exit 2). `--print` prints the text and writes nothing.

| Found | Target |
|---|---|
| a Cargo workspace, or a package outside one, with a test | `rust` |
| a `go.mod` with a `*_test.go` file | `go` |
| pytest settings or the pytest dependency, and a test file | `pytest` |
| a `test` script that is one plain call of Vitest, Jest or `bun test`, after nothing but lint or type checks | that runner; any other script stays a `command` |
| a top `CMakeLists.txt` that declares tests | `cmake` |
| one .NET solution with a test project | `dotnet test` as a `command` |

- While the installed version cannot run a target's runner, `init` writes the project's own test command as a `command` target.
- The `test` script at a JavaScript workspace's root stands for all its packages. Without one, each package with a `test` script is a target.
- With several targets, each project in its own folder `owns` it and `reaches` the projects that depend on it. Any other file runs every default target.
- It writes no rule, no lint or typecheck unit and no budget. It skips manifests below folders such as `fixtures`, `testdata` and `vendor` without naming them. Anything else it left out stands, with the reason, in its output and in the file's comments.

## Other sections

| Section | What it does | Learn more |
|---|---|---|
| `[general]` | `min-version`, `id`, `include`, `show-insights`, `tier` | `fastgate config explain general.tier` |
| `[test]` (`[testing]`) | `budget`, `fail-fast`, `threads` | `fastgate config explain test.budget` |
| `[step.<name>]` | a preparation command several targets `needs`, run once per run | `fastgate config explain step` |
| `[share]` | the most of the machine this project's runs may hold at once, across its worktrees | `06_queue-and-status.md` |
| `[rust]` and `[rust.test]` | `threads`, `all-targets`, `no-deps` (project-only), `budget`, `build-once`, `one-target`, `share-builds`; `[rust.lint]` and `[rust.typecheck]` take `all-targets`, `no-deps` (project-only), `threads` | `fastgate config explain rust.test.one-target` |
| `[rust.test.profile]` | `opt-level`, `debug` (default `0`), `incremental`, `codegen-units`, `split-debuginfo` (or `"project"`), plus `.dependencies` and `.package.<name>` | `fastgate config explain rust.test.profile.debug` |
| `[lint]`, `[format]`, `[typecheck]` | `threads` for every tool of that category | `fastgate config explain lint.threads` |
| `[typescript]`, `[python]` and their tables | `threads`, and mypy's cache | TypeScript, Python and Go settings, above |
| `[go]` and `[go.test]` | `threads`, `budget` for Go test targets | `fastgate config explain go.test.budget` |
| `[ram]` and `[retention]` (global) | machine RAM build `budget` and cache retention (`max-pass-bytes`, `max-trace-bytes`) | `fastgate config explain ram.budget` |
| `[log]` | where each run writes `run.log` and `report.json` | `fastgate config explain log.dir` |
| `[selection]` | `ignore-untracked`: untracked paths that never count as changed | `fastgate config explain selection.ignore-untracked` |
| `[cache]` | `reuse` (project or global), names to leave out of every key (project-only), plus `strip-session-env`, `env-mode`, and `pass-env` (project or global) | `04_cache.md` |
| `[database.<name>]` | a test PostgreSQL server with a fresh copy per test case; a Rust target names it with `database` | Rust targets, above, and `fastgate db --help` |
| `[external]` | named filesystem trees targets read outside Git | `fastgate config explain external` |

`fastgate run`, `fastgate gate`, `fastgate lint` and `fastgate typecheck` remove inherited session variables from both the pass key and the workload environment before starting work, and on Unix hosts normalize the locale to the first available of `C.UTF-8`, `en_US.UTF-8`, and `C` via `LC_ALL` (removing inherited `LANG`, `LANGUAGE` and other `LC_*` names; Windows leaves the inherited locale in the environment and the pass key). A value set in a target or prepare step's own `env` always wins and enters the key; when a target's `env` or `[cache] pass-env` names another locale variable such as `LANG` without setting `LC_ALL`, fastgate drops its fixed `LC_ALL`.

The built-in stripped noise list covers:

- terminal emulators and shell state: `OSC7577_TOKEN`, `ITERM_SESSION_ID`, `KITTY_WINDOW_ID`, `TERM_SESSION_ID`, `TMUX`, `TMUX_PANE`, `WEZTERM_PANE`, `WT_SESSION`, `WINDOWID`, `ALACRITTY_LOG`, `ALACRITTY_SOCKET`, `ALACRITTY_WINDOW_ID`, `KITTY_LISTEN_ON`, `KITTY_PID`, `KITTY_PUBLIC_KEY`, `KONSOLE_DBUS_SERVICE`, `KONSOLE_DBUS_SESSION`, `KONSOLE_DBUS_WINDOW`, `KONSOLE_VERSION`, `SHELL_SESSION_ID`, `GNOME_TERMINAL_SCREEN`, `GNOME_TERMINAL_SERVICE`, `VTE_VERSION`, `COLORFGBG`, `TERMINATOR_DBUS_NAME`, `TERMINATOR_DBUS_PATH`, `TERMINATOR_UUID`, `TILIX_ID`, `WEZTERM_UNIX_SOCKET`, `WT_PROFILE_ID`, `STY`, `ZELLIJ`, `ZELLIJ_PANE_ID`, `ZELLIJ_SESSION_NAME`, `TERMINAL_EMULATOR`, `VSCODE_GIT_ASKPASS_EXTRA_ARGS`, `VSCODE_GIT_ASKPASS_MAIN`, `VSCODE_GIT_ASKPASS_NODE`, `VSCODE_GIT_IPC_HANDLE`, `VSCODE_INJECTION`, `VSCODE_IPC_HOOK_CLI`, `OLDPWD`, `PWD`, `SHLVL`, `TERM`, `TERM_PROGRAM`, `TERM_PROGRAM_VERSION`, `COLORTERM`, `LS_COLORS`, `LSCOLORS`, `LESS`, `PAGER`, `ZSH`, `P9K_SSH`, `P9K_TTY`, `_P9K_SSH_TTY`, `_P9K_TTY`, `MISE_SHELL`, and `__MISE_*`;
- agent and herdr sessions: `CLAUDECODE`, `AI_AGENT`, `CLAUDE_CODE_*`, `CLAUDE_PID`, `CLAUDE_EFFORT`, `CLAUDE_CONFIG_DIR`, `CLAUDE_PLUGIN_DATA`, `CLAUDE_PLUGIN_ROOT`, `CLAUDE_PROJECT_DIR`, `AGY_CLI_DISABLE_AUTO_UPDATE`, `GEMINI_CLI`, Codex per-session names (`CODEX_CI`, `CODEX_INTERNAL_ORIGINATOR_OVERRIDE`, `CODEX_MANAGED_BY_BUN`, `CODEX_MANAGED_BY_NPM`, `CODEX_MANAGED_BY_PNPM`, `CODEX_SANDBOX`, `CODEX_SANDBOX_NETWORK_DISABLED`, `CODEX_SHELL`, `CODEX_THREAD_ID` — user settings such as `CODEX_HOME` and `CODEX_API_KEY` stay), `CSWAP_*`, and `HC_*`;
- desktop and login sessions: `DBUS_SESSION_BUS_ADDRESS`, `DESKTOP_SESSION`, `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`, `GDMSESSION`, `GNOME_DESKTOP_SESSION_ID`, `GNOME_SETUP_DISPLAY`, `GPG_AGENT_INFO`, `SSH_AUTH_SOCK`, `SSH_CLIENT`, `SSH_CONNECTION`, `SSH_TTY`, `QT_ACCESSIBILITY`, `QT_IM_MODULE`, `QT_IM_MODULES`, `GTK_MODULES`, `XMODIFIERS`, `LaunchInstanceID`, `SECURITYSESSIONID`, `__CFBundleIdentifier`, and the exact login-session names `XDG_SESSION_CLASS`, `XDG_SESSION_DESKTOP`, `XDG_SESSION_EXTRA_DEVICE_ACCESS`, `XDG_SESSION_ID`, `XDG_SESSION_PATH`, `XDG_SESSION_TYPE`;
- systemd and wrapper state: `INVOCATION_ID`, `JOURNAL_STREAM`, `MANAGERPID`, `SYSTEMD_EXEC_PID`, and `GATE_LID`.

Three `[cache]` keys control the environment:

- `strip-session-env = ["PROJECT_SESSION_ID"]` — additional exact inherited variable names to remove (default `[]`). `PATH`, `HOME` and names starting with `FASTGATE_`, `FG_`, `GIT_`, `LD_` or `XDG_` (except the six `XDG_SESSION_*` names above) are reserved.
- `env-mode = "inherit" | "strict"` — default `"inherit"` keeps every inherited variable outside the noise list; `"strict"` forwards only declared variables (target `env` and `pass-env`) and the built-in tool list (`PATH`, `HOME`, `TMPDIR`, `LC_ALL`, compiler and Cargo variables, and language-carried variables), removing everything else from both the workload and the pass key.
- `pass-env = ["SSH_AUTH_SOCK", "DISPLAY"]` — exact inherited variable names to keep (default `[]`). In both `"inherit"` and `"strict"` modes, `pass-env` wins over the built-in noise list and locale normalization: a listed name is never stripped, reaches the workload, and stays in the pass key (for example `SSH_AUTH_SOCK` for private Git fetches, `DISPLAY` for headed browsers, `LANG` to keep the host locale and drop fastgate's fixed `LC_ALL`, or `LC_ALL` to keep the caller's `LC_ALL` even when a target sets `LANG`). In `"strict"` mode, listed names are forwarded beside `env` and the built-in tool list. Names set or omitted per start by the shell, systemd or fastgate (`FASTGATE_*`, `_`, `OLDPWD`, `PWD`, `SHLVL`, `INVOCATION_ID`, `FG_TEMP_CONTROL`, `TMPDIR`, `CARGO_BUILD_JOBS`, `RUST_TEST_THREADS`, `CMAKE_BUILD_PARALLEL_LEVEL`, `CTEST_PARALLEL_LEVEL`) cannot be listed here, and naming the same variable in both `pass-env` and `strip-session-env` is a config error.

`fastgate check` reports inherited names without values.
