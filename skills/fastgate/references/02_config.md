# Write and adapt fastgate.toml

`fastgate.toml` names the targets (the checks fastgate can run), the groups, and the ordered `[[rule]]` list that gives each changed path an owner. Start from a template in `templates/`, then change it with the facts below. `fastgate config explain <key>` gives any key's meaning, type and default from the installed program.

## Contents

- Where the config lives
- Targets
- Selection: from changed paths to targets
- Lint, format and typecheck units
- Budgets and tiers
- Rust targets
- `fastgate check`
- `fastgate init`
- Other sections

## Where the config lives

`fastgate.toml` sits at the project root. fastgate finds it by walking up from the current folder to the checkout root, and every path in it is relative to that root. Values come in layers, lowest first:

1. built-in defaults;
2. the global config, `fastgate.toml` in the fastgate home, for one machine;
3. the project file and the files `project.include` merges into it;
4. `fastgate.extra.json` beside it, for options a tool writes;
5. `fastgate.local.toml` beside it, for one person's settings in one checkout. Git must ignore it (FG2026);
6. `FASTGATE_*` variables, such as `FASTGATE_BUDGET`;
7. command-line flags, such as `--budget`.

`fastgate config show` prints every value set, with the file, line and column it came from. `fastgate config schema` prints the JSON Schema of `fastgate.toml`.


## Targets

A target is `[target.<name>]`. Its `runner` says how it runs.

| `runner` | Runs | Keys you usually set |
|---|---|---|
| `rust` | Cargo tests with the built-in `fastgate` runner | `packages` (as `cargo test -p` takes them), `manifest` (default `Cargo.toml`), `features`, `filter` (case name substring), `run-ignored`, `case-wrap` (native case command prefix) |
| `go` | `go test` over `packages` (default `["./..."]`), each top-level test, example and fuzz target judged on its own | `packages`, `cwd`, `trimpath` |
| `command` | one command or one launch per tracked test file, with optional JUnit reports | `command` or `per-file`, `junit`, `cwd`, `env`, `threads` |
| `parts` | named opt-in leaf targets in a fixed order, as one target | `parts` |
| `ruff`, `oxlint`, `oxfmt`, `clippy`, `rustfmt`, `mypy`, `ty`, `tsc` | a lint, format or typecheck unit | see the units section below |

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
| `env` | variables set for every child of the target |
| `cache-inputs` | `"declared"`: a promise that the rules name every checkout input. A Rust target needs it to reuse a pass, and then its packages count as named too (`03_commands.md`). See `04_cache.md` |
| `path-independent` | Declares that checkout-local paths cannot affect the result. Default `false`. Reserved for declared-input pass records. |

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

Order the rules from narrow to broad, because the first match wins. The templates put shared files (the config, lockfiles at the root, the toolchain file) in a group that `reaches = ["@default"]`, and documentation in an `ignore` rule.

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
- `root` is the unit's working folder, relative to the project root. `paths` limits the files or folders it checks. `project-file` names the TypeScript config for `tsc`.
- File-based lint and format check changed files. A change to `fastgate.toml` checks the unit’s whole scope. A change to a tool’s own config checks the unit’s whole scope. rustfmt scopes config changes to the affected files. Typecheck and Clippy run the selected units in full.

Rust units use the exact Rustup release in the nearest `rust-toolchain.toml`. Install the `clippy` and `rustfmt` components. Clippy requires Rust 1.97 or newer and a committed Cargo lockfile. Read its version with `cargo clippy --version` and rustfmt's with `rustfmt --version`. Set `version` to the version before the build hash.

A Clippy unit at the Cargo workspace root checks every workspace package by default. A unit rooted at a member checks that member. Use `--package=<name>` in `args` to choose packages explicitly. Cargo dependency changes select their consumers in the test, lint and typecheck rungs. You can also pass `--features=<list>`, `--all-features` or `--no-default-features`. Configure the same tool, root, version and arguments on lint and typecheck. When lint and typecheck run in the same gate, typecheck can reuse the fresh lint result for an identical invocation if its watched inputs still match. Cargo build artifacts are kept in a checkout-specific folder under the project’s lint cache. Clippy config discovery follows the selected package roots, local path dependencies, and `CLIPPY_CONF_DIR`. Cargo config imports count as inputs. Fastgate enforces warning denial from the report when Cargo exits successfully with warnings in JSON mode.

rustfmt checks selected Git Rust files. The effective `rustfmt.toml` can set the edition. Otherwise fastgate uses the configured edition, the Cargo target edition, or the package edition for files that are outside a Cargo target. For a Rust file outside a package, set `args = ["--edition=2024"]` with its actual edition. An edit to a formatter config or package manifest checks the files that use it. Declared formatter verdicts also bind the selected file set.

Format the whole project once before the first `fastgate gate`, as step 6 of `SKILL.md` § Adopt fastgate in a repository says.

A `command` target with `rung = "lint"` or `"typecheck"` loads, but `fastgate gate` and `fastgate lint` count only units. Run other linters from the project's own gate (`09_wiring.md`).

## Budgets and tiers

Each test case is judged on its own time against its target's `budget`. A target that reports cases (a `rust` or `go` target, or a `command` target with `per-file` or `junit = true`) takes `[defaults] budget`, `30s` unless set, in the `fast` tier. In the `heavy` tier such a target sets its own `budget`, and FG6003 stops it without one. A case over its budget fails the run with FG6011, and the runner stops a case at three times its budget. Durations are whole numbers with `h`, `m`, `s` and `ms`, largest first, such as `1m30s`. `timeout` (default `60m`) is a separate backstop for a process that hangs outside any one case.

A whole-command target without `junit`, and a `parts` target, run as one case and get no budget unless they set one, so only `timeout` limits them. Set `budget` to judge the whole command's time, or turn on `junit` so each case is judged.

## Rust targets

- Commit `Cargo.lock`, as step 5 of `SKILL.md` § Adopt fastgate in a repository says. When a Rust target stops with exit 3 and a hint to run `mise install`, read the target's log first, because a missing lockfile shows only there.
- The built-in runner applies `case-wrap` only to native test cases. The command receives the test executable and its arguments. For database tests, start a database session and set `case-wrap = ["fastgate", "wrap-db"]`.
- `fastgate plan` can add Rust targets from Cargo metadata that the rules miss.
- A run's Rust targets that agree on folder, wrapper, `env`, `needs`, manifest, `target-dir` and `profile`, and that each name `packages`, build with one `cargo test --no-run` for every package they declare, so Cargo compiles each crate once. Each target's `features` go to that call as `package/feature`, so they turn on in its own package, and in others only where that package's feature table carries them (`bx = ["a/y"]`); its tests then see the features Cargo unifies across the call, as one workspace `cargo test` with those features does. A target with `features` joins only when it names one package by its name, every feature is that package's own, and every other target that names that package asks the same features of it; otherwise it builds alone. A target whose own package fails to compile in a call that carries other targets' features builds alone, so another target's feature never fails it. The call selects every target kind a member names (`lib`, `bins`, `tests`, `test`), and each target runs only its own tests. When that would build a test some member does not run, the members that name the same kinds share a call instead. Targets that name no kinds group only with each other. Each target keeps its own verdict, and its `--json` report row says `"rust_build": "group"`; the build counts once in the run's `build_ms`, on the target that ran it. A pass stored from a group build is reused only by a group build, and one stored alone only by an alone build. A run that selects one such target builds it alone (`"alone"`), with its own features, unless `[rust] one-target = "group"`. `[rust] build-once = false` gives every target its own Cargo call.
- Set `[rust.test-profile]` in the global `fastgate.toml`, the project file, or `fastgate.local.toml`. Each later layer overrides only the fields it sets. For example, `opt-level = 0` in the global file selects unoptimized tests across projects. Fastgate applies each set field to Cargo's default test profile and its existing package overrides. Cargo's usual incremental compilation rules still apply, including `CARGO_INCREMENTAL`. Targets that set `profile` use that profile's own settings.
- Cargo controls its output directory by default. Set a positive `[builds] ram-budget` in the global config to let fastgate place eligible Rust builds on an existing tmpfs. An explicit `target-dir`, a custom Cargo output setting, or a run that borrows an enclosing lease keeps Cargo's original placement. Cargo keeps native and WASM output in their respective target profiles.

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
| FG4012 | a tracked file matches no rule, so a change to it runs every default target | give it an owner, or an `ignore` rule |
| FG4013 | an owner reaches no target a change can select | point its `reaches` at a default or affected target |
| FG4014 | a `reads` glob matches no tracked file | fix the glob |

`fastgate check` reads only tracked files, so `git add` new files before you run it (step 7 of `SKILL.md` § Adopt fastgate in a repository).

## `fastgate init`

`fastgate init` writes a commented `fastgate.toml` in the current folder. It discovers Rust packages listed in `Cargo.toml`, JavaScript packages whose `package.json` declares a test script, with their workspaces, and a pytest target for `pyproject.toml`. It reads the manifests and runs nothing. It refuses to overwrite an existing file (exit 2). Its targets have no rules and no lint units, so a change to any path runs every target until you add them.

## Other sections

| Section | What it does | Learn more |
|---|---|---|
| `[project]` | `id`, `include` | `fastgate config explain project.id` |
| `[defaults]` | `tier`, `budget`, `fail_fast` | `fastgate config explain defaults.budget` |
| `[step.<name>]` | a preparation command several targets `needs`, run once per run | `fastgate config explain step` |
| `[share]` | the most of the machine this project's runs may hold at once, across its worktrees | `06_queue-and-status.md` |
| `[rust]` | `build-once` and `one-target`: whether a run's Rust targets share one Cargo build | `fastgate config explain rust.one-target` |
| `[rust.test-profile]` | `opt-level`, `debug`, and `incremental` for Cargo's default test profile | `fastgate config explain rust.test-profile.opt-level` |
| `[log]` | where each run writes `run.log` and `report.json` | `fastgate config explain log.dir` |
| `[selection]` | `ignore-untracked`: untracked paths that never count as changed | `fastgate config explain selection.ignore-untracked` |
| `[cache]` | directory exclusions for the declared-inputs walk and `strip-session-env` | `04_cache.md` |
| `[database.<name>]` | a test PostgreSQL server with a fresh copy per test case | `fastgate db --help` |
| `[external]` | named filesystem trees targets read outside Git | `fastgate config explain external` |

`fastgate run`, `fastgate gate`, `fastgate lint` and `fastgate typecheck` remove known inherited terminal and shell session variables before starting workloads. Add exact names with `[cache]` `strip-session-env = ["PROJECT_SESSION_ID"]`. The default list of additional names is empty. Values set in a target or prepare step's `env` still reach that workload. `PATH`, `HOME` and names starting with `FASTGATE_`, `FG_`, `GIT_`, `LD_` or `XDG_` are reserved. `fastgate check` reports inherited names without values.
