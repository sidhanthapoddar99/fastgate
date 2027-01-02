# Boundaries: the code and its checks

A boundary is one part of the code with its checks, in `.fastgate/boundaries/<name>.yaml`. It says which files belong to it and which language they are in. Lint, format, type check and tests come by themselves. `02_config.md` holds what is the same for every config file: paths, `{name}`, `limit`, `reuse` and which value wins.

```yaml
# .fastgate/boundaries/api.yaml
paths: [services/api/**]
language: rust
```

This gives `api.lint`, `api.format`, `api.typecheck` and `api.unit`, the group with all its tests. Every option once: `templates/complete/boundaries/comprehensive.yaml`.

## Contents

- Cut the code into boundaries
- Options at the top
- Lint, format and type check
- Tests, and `after`
- Files that a test reads
- Your own commands: `custom`
- What a change runs
- Languages: Rust, Python, TypeScript and JavaScript, Go, C and C++, C#

## Cut the code into boundaries

- **One language for each boundary.** A frontend and a backend are two boundaries. JavaScript files may lie in a TypeScript boundary. Two boundaries of different languages may name the same paths.
- **`uses` names the boundaries whose files its checks need too.** An edit in `shared` runs the checks of each boundary with `uses: [shared]`, and not the other way round. It follows further: when `shared` uses `schema`, an edit in `schema` runs them as well. **Python, TypeScript and JavaScript tests need the line for each boundary that they import**, because the files learned from pytest, Vitest or Jest can be incomplete and a new machine has no record. `fastgate check` names a line that is missing (FG2068): run it after a new import across boundaries.
- **Leave ignored folders out of `paths`** where you can. `apps/**` also reaches a folder of output that Git ignores, and when something writes there while tests run, they can lose their pass.
- **A boundary may have no language**, only `paths`: for files that others use, such as a lockfile, a schema or a toolchain file. Without a language it can hold `custom` commands.
- Leave files out with `!`: `paths: [services/api/**, "!services/api/tmp/**"]`. The last match wins.
- Name it after the code, not after a test. Two names may not differ only in case.
- Every code file belongs to a boundary, else FG2046 warns, because no check would see an edit to it. `strict: [unowned-code]` makes it an error (`02_config.md`).

```yaml
# .fastgate/boundaries/schema.yaml: read by both apps
paths: [schema/**]
```

```yaml
# .fastgate/boundaries/web.yaml
paths: [web/**, package.json, bun.lock]
uses: [schema]
language: typescript
```

## Options at the top

| Key | Meaning |
|---|---|
| `description` | what this part of the code is |
| `paths` | the files that belong to it. The only key that must stand there. Docs among them don't count: § Files that a test reads |
| `uses` | other boundaries whose files count too |
| `language` | `rust`, `python`, `typescript`, `javascript`, `go`, `c` (C and C++) or `csharp` |
| `root` | where the code lies: the folder of its `Cargo.toml`, `pyproject.toml` or `package.json`, or a list. fastgate finds it by itself; write it when it picks the wrong one |
| `platform` | Rust: the system that lint and type check look at, such as `wasm32-unknown-unknown`, for code that exists only there. Tests stay on this computer |
| `recipes`, `resources`, `reads` | for all its groups of tests. A group's own are added. `reads` holds for `custom` too; a recipe or a service stands in the `custom` that needs it. `recipes` or `resources` at the top without any group of tests is an error at load |
| `env` | variables for all its tests and `custom`. A group's own win, name by name |
| `when`, `limit`, `case-limit`, `parallel`, `reuse`, `wrap` | the normal value for its tests and `custom`. `wrap: []` drops `checks.wrap` here. A `custom` without `report` and `each` has no single tests, so `case-limit` is not for it |
| `target-dir` | Rust: Cargo's build folder for its tests. Name one inside the checkout, because `ram.budget` serves no other |
| `variables` | `{ keep: [NAME], remove: [NAME] }`: names of your shell that its tests and `custom` keep or take away, beside those of `checks` (this boundary wins over `checks` for its own checks) |
| `lint`, `format`, `typecheck`, `test`, `custom` | the checks, below |

## Lint, format and type check

| Language | Lint | Format | Type check |
|---|---|---|---|
| Rust | clippy | rustfmt | clippy |
| Python | ruff | none yet, see § Python | mypy or ty |
| TypeScript | oxlint | oxfmt | bun or tsc |
| JavaScript | oxlint | oxfmt | none |
| Go, C, C++, C# | none yet, use `custom` | none yet | none; the test build compiles the code |

- **They come when the project has the tool:** its settings (`ruff.toml`, `[tool.ruff]`, `.oxlintrc.json`, `[tool.mypy]`, `tsconfig.json`), an entry in its packages, or a name under `tools` in the language's file. Rust always has them. `fastgate check` names the ones that are missing. fastgate installs nothing.
- With `paths: [src/**, src/lib/**]`, a file listed under both paths counts once. Each path still needs a matching file.
- **The rules stay in the tool's own settings**, such as `ruff.toml`. fastgate has no key for them.
- **A tool is looked for** in `node_modules/.bin` and `.venv/bin` at the code's root and above it, then on `PATH`.
- **Rust packages follow the manifest or a matching `.rs` file.** With `paths: [crates/a/**, crates/b/limits.json]`, an edit to the JSON file selects the boundary and counts when the build reads it. Only `a` joins Clippy and the default test group. Rustfmt checks Rust files. Add `crates/b/Cargo.toml` or a matching Rust source to include `b` too.
- **Boundaries share one run.** Those of one language with the same root, `flags` and `platform` are checked in one call, which names the packages of these boundaries. It is then called `lint.<root>`, such as `lint.backend`; `lint.rust` when the root is the main folder; `lint.web-python` when two languages share a root. `api.lint` finds it all the same.
- Lint and format wait for nothing, so they take no `recipes`. Only Rust's Clippy, which is lint and type check in one run, waits for `typecheck.recipes` (unless `typecheck: false`).
- Before the first run, format the whole project once with the tool itself. No check edits a file.

```yaml
lint:
  except: [services/api/generated/**]   # not linted, and still counts for tests
  also:
    windows: { platform: x86_64-pc-windows-msvc }   # api.lint-windows
format: false                           # switched off here
typecheck:
  recipes: [types]                      # it reads a file that this recipe makes
```

| Key | In | Meaning |
|---|---|---|
| `false` | all three | this check is off for the boundary |
| `except` | all three | files that are not checked. An edit to one still runs the tests. In Rust, excluding a whole Cargo package takes that package out of Clippy's call and of the type check. Use it for a gap that the project accepts, such as generated code: without it, a changed file that no check saw stops the run (FG9016) |
| `flags` | all three | more words for the tool. Only options, no paths, and not those that fastgate sets: edits, report, exit code, threads. See below what each tool takes |
| `alone` | all three, and `also` | run this check in a tool call of its own instead of sharing one with other boundaries; use it when another crate in the same call would switch on features that this one must not see. Normal `false` |
| `also` | `lint`, `typecheck` | the same check once more, by name, with its own `flags`, `platform`, `features` and `alone`. It takes nothing from the first one. A run that would make the same call as another one is not made: the other one answers for both names |
| `platform`, `features`, `all-targets`, `no-deps` | `lint`, `typecheck` | Rust only |
| `project` | `typecheck` | the project file of TypeScript, such as `web/tsconfig.check.json`, or a list of them. Normal: the `tsconfig.json` at the root of the code or above it |
| `recipes` | `typecheck` | its own recipes. The ones at the top are for tests only. When it reads a file that a recipe makes and does not name the recipe, it gives no pass and says which one is missing |

| Tool | `flags` |
|---|---|
| clippy | `--all-features`, `--no-default-features`, `--package=<name>`. Not `-- -Dwarnings`: a warning is red anyway, and levels of lints go in `[workspace.lints]` of `Cargo.toml` |
| rustfmt | `--edition=2024`. The rest goes in `rustfmt.toml` |
| ruff, Oxlint, Oxfmt | their options, such as `--extend-select=S` or `--type-aware` |
| mypy, ty, tsc, bun check | none. Use the tool's own config file |

`lint`, `format` and `typecheck` may stand in the file of the language too, for every boundary of it. `except` there holds for the files of that language. What that file turns off, one boundary turns on again with `lint: true`, or with options of its own.

## Tests

Without `test`, all tests of the boundary are one group, `unit`. Write groups when some tests need something of their own:

```yaml
test:
  unit: {}                          # all tests without #[ignore]
  database:
    packages: [api-db]
    ignored: only
    resources:
      - database.postgres: { refresh: each-test }
  browser:
    files: [web/e2e]
    when: asked
    limit: 20m
```

fastgate does not leave a test out of one group because another one has it, so say it: `packages` or `files`, and for Rust `only`, which picks, and `except`, which leaves out.

**A test file that nothing would run is an error**, because it would look like a test that passed. This holds for a boundary without `test`:

| The boundary has | What happens |
|---|---|
| Python: a file `test_*.py` or `*_test.py`, or one that `python_files` of pytest names | `unit` runs it with pytest, also when the project names pytest nowhere. Without pytest the run fails and says how to install it |
| TypeScript, JavaScript: a test file (`.test.`, `.spec.`, `_test`, `_spec`, `__tests__/`, or a name from `include` of Vitest or `testMatch` of Jest), and the project shows no test tool | FG2013. Name the tool in the language's file: `tools: { test: vitest }` |
| Python, TypeScript, JavaScript: a test file outside the folders of its projects | FG2013. Name the folder where it runs in `root`, beside the others |
| Rust: `.rs` files that belong to no package fastgate can find | FG2013. Check the workspace members and the boundary's `root` |

- `test: false` says that fastgate should not run them, as `lint: false` does for lint. A full run still needs one test somewhere in the project, and a `custom` with `type: test` is one.
- A `custom` with `type: test` in the boundary is an answer too, and so is a group of another boundary that runs the file.
- **Rust packages left out of every group also get FG2069.** For a boundary with two crates, `test: { unit: { packages: [app, core] } }` includes both. To select an exact version, use `packages: [app@0.1.0]`. The prefix `app@0.1` also matches `0.1.2` and leaves out `0.10.0`. If a test tool depends on a registry copy of the same name and version, keep `packages: [app]`. For tests, doctests and Clippy checks, fastgate passes Cargo the workspace package ID when the lockfile shows both copies. A package of the same name in another workspace still needs its own matching group. The warning cannot tell which individual tests `only` or `except` leaves out.
- **With groups under `test`, a test file that no group takes warns with FG2069** in `fastgate check` and `run`. Add its folder to a group's `files` (with `when: asked` if it runs only by name), or set `test: false`.

**Which tests:**

| Key | For | Meaning |
|---|---|---|
| `packages` | Rust, Go | normal: every package of the boundary |
| `files` | Python, TypeScript, JavaScript | test files, or a folder with them, from the project's main folder. They belong to this boundary or to one that it `uses`, also through others. Any other is an error, because a pass would not count it |
| `programs` | Rust | `lib`, `bins`, `tests` (all test files) or the name of one test file. `doc` needs a group of its own |
| `features` | Rust | Cargo features |
| `only`, `except` | Rust | modules such as `login::`, or parts of names. Elsewhere use `flags` of the tool, such as `flags: [-k, smoke]` for pytest. Go: § Go |
| `ignored` | Rust | tests marked `#[ignore]`: `skip` (normal), `only`, `all` |
| `project` | C# | the solution or project to test |
| `tool` | TypeScript, JavaScript | `vitest`, `jest` or `bun`, when this group has another one than the language's file says |

**What they wait for and use:**

| Key | Meaning |
|---|---|
| `recipes` | recipes that must be done first: `types`, or one block, `engine.data` |
| `resources` | services that must run: `database.postgres`, or `database` for all of the file. With options: `refresh`, `args`, `at-once` (`18_resources.md` § What a group of tests asks for: `refresh`) |
| `after` | groups that run first when they are part of the run. Only the order: nothing is handed over, and a red one stops nobody unless `fail-fast` is on. A group of another boundary has its full name, `shared.unit` |
| `reads`, `looks`, `writes`, `data-readers` | § Files that a test reads |
| `request` | a free `port`, a `name` that nobody else uses, or an empty `folder`, by the variable that gets it: `request: { API_PORT: port }`. Each program that fastgate starts gets its own. A Rust test is a program; pytest, Vitest and Jest run many tests in one |
| `env`, `args` | variables, and values for `{name}`. `env: { TEST_DATABASE_URL: "{DATABASE_URL}" }` gives an exported variable another name, and `"{DATABASE_URL}?sslmode=disable"` adds to it. At the top of the boundary it holds for all groups |
| `flags` | more words for the test program, but none that fastgate sets itself, such as `--nocapture` or `--test-threads`. Not for Go |
| `container-images` | images that the tests' own code starts, such as `["redis:8"]`. Use `[]` only for fakes. Without the key a command that names an engine runs each time (`04_reuse.md` § Containers) |

**Only for an exception:** `description`, `root` (where the tests run; `files` still starts at the main folder; not for C), `limit`, `case-limit`, `parallel`, `reuse`, `wrap` (`[]` drops an outer `wrap`), `build-type` (Rust, C, C#), `target-dir` (Rust), `runtime` (Vitest), `bunfig` and `isolate` (Bun), `split` (pytest), and `when`:

| `when` | The group runs |
|---|---|
| `always` | in every run that a change reaches, and in a run of everything |
| `change` | the same as `always` |
| `asked` | only when someone names it, `fastgate run web.browser`, or with `fastgate run --all`. For slow tests, and ones that reach a real service. Neither a bare `fastgate run` nor `fastgate run <boundary>` starts it, and both say `not run: web.browser (when: asked)`; a boundary with only `when: asked` groups is an error naming them |

### A group with its own root

Use a group's `root` when only its tests start in another folder. For example, a boundary for scripts can run a package from the workspace of a boundary it uses.

```yaml
language: rust
paths: [scripts/check]
uses: [code]
test:
  smoke: { root: apps/api, packages: [server], programs: [lib] }
```

If a Rust harness needs a launcher, set Cargo's runner. For example, `[target.'cfg(unix)']` with `runner = ["./tools/start", "--test"]` in `.cargo/config.toml` wraps both listings and each case. The target's `CARGO_TARGET_<TRIPLE>_RUNNER` wins over a triple entry, which wins over a matching cfg. A launcher must forward the executable, arguments, output and exit code. Ambiguous cfg matches stop the check.

With a Rust group such as `unit: { packages: [core, bridge] }`, an unfiltered run can start doctests alongside native tests after the build and discovery. A one-slot doctest call needs a free build turn and enough of the run’s own memory. A native case can use an idle core or borrowed memory while the doctest waits. When that case takes a freed slot, its memory charge drops to the slot’s limit. For example, if another group becomes ready to build, even a previously timed one-slot call stops and retries after its native tests. Without timings, fastgate tries one slot until the last native case ends. If the doctests are still running, fastgate stops that call and waits for its processes to exit. It then runs the complete suite with all available threads. Only the complete run supplies results and timing, so a doctest can execute twice. If Cargo reused no artifacts and a selected library disables both tests and doctests, the explicit doctest call waits for all compiler jobs because Cargo can still build that library. A later run can wait for all threads when the measured doctests would take longer on one. A filter, one thread or a process guard that cannot stop doctests separately keeps them after the tests.

A Rust group such as `docs: { programs: [doc], packages: [core, bridge] }` expects suites only from libraries Cargo can doctest. A `cdylib` alone has none. A library that also builds an `rlib` still runs. An explicitly selected program with no cases fails with FG6013. A whole suite that reports zero tests can pass and says `no test here yet`.

With no boundary `root`, Rust looks for `Cargo.toml` in the group's folder and its parents. A working folder outside the Cargo project can still use the boundary's manifest. Go package paths start at the group's folder. Lint, format and type checks still follow the boundary. Keep the code in `paths` or `uses` so edits count for the pass.

## Files that a test reads

fastgate sees by itself the files of the boundary and of `uses`, what a Rust or C build read, and on Linux many files that a test opens. Name the rest, because an edit to a file that nobody counts leaves an old pass standing:

- `reads: [docs/**, testdata/orders.json]`: the content of these files counts. A document in `paths` alone does not count. A file that pytest collected cases from counts after that run. `02_config.md` § What counts for a pass, and `.fastignore` says what a doc is. A file that Git ignores needs its full name. `fastgate check --reads api.unit` finds what is missing.
- Use `reads: ["data/**", "!data/generated/**", "data/generated/keep.json"]` to leave out generated files except one. The last matching line wins, including a line that names a parent folder. A file that also counts through `paths` or `uses` still counts that way.
- `looks: [.insta.yaml]`: plain paths (files or folders) where only whether something is there and its kind count, not its content.
- `writes: [api/snapshots/**]`: files of the project that the tests write again. Without it a test that changes a counted file loses its pass (FG6038).
- `data-readers` (Rust and C test groups only) says which tests read a file that the build does not read, such as a fixture. An edit of it then runs only these tests. Without it such an edit runs the whole group.

  ```yaml
  test:
    unit:
      data-readers:
        "crates/**": []                                     # read only by the package that holds the file
        "crates/parser/fixtures/**": ["linter"]             # also by the package `linter` and what is built from it
        "crates/parser/corpus/**": ["cli --test corpus"]    # also by one integration test of the package `cli`
  ```

  - In C a reader is the name of a CTest test, and `[]` says that no test reads the file while it runs.
  - Each line is a promise for its own files. A file that two lines name has the readers of both. A file that no line names counts for all tests.
  - `reads` never narrows; it only adds files to the group.
  - A glob that matches no file, or a reader that is not there, stops `run`, `plan` and `check` with FG4015 (exit 2), because the files or the test may have moved.
  - A forgotten reader gives a pass over a file that its test never saw again. In Rust one change in a hundred runs every package to find it.

What a recipe made counts for every group that names it, and so does what the recipes before it made. The group needs no `reads` for that. When `reads` names files below its `writes`, only those count: for a recipe that makes a large copy, of which one group needs a part. A group may also run in such a copy: `root` and `files` below the `writes` of its recipe are looked up after the recipe has run.

**`reads: ["**"]` counts every file, so the check runs after every edit.** Write it only for a check that looks at the whole repository.

## Your own commands: `custom`

For a tool or a language that fastgate does not know. A boundary without a language may hold them too.

```yaml
# .fastgate/boundaries/scripts.yaml
paths: [scripts/**]

custom:
  shellcheck:
    type: lint
    run: [shellcheck, "{file}"]
    each: ["scripts/*.sh"]          # one run for each file
    reads: []                       # nothing besides this boundary's files
  e2e:
    type: test
    root: web                       # where the command starts
    run: [bun, run, e2e, "--reporter=junit", "--out={junit}"]
    report: junit                   # it writes a list of its tests
    reads: [web/**]
    when: asked
```

| Key | Meaning |
|---|---|
| `type` | `lint`, `format`, `typecheck`, `test` or `check`: its place in a run. `check` runs after the tests. Must stand there |
| `run` | the command. Must stand there |
| `each` | globs: one run for each file, whose path is `{file}` |
| `report` | `junit`: the command writes its list of tests to `{junit}`, which is `$FASTGATE_JUNIT`. Then each test is judged, timed and kept by itself. Without it the exit code decides |
| `reads` | what counts besides the files of the boundary and of `uses`. What the command names counts by itself, but not a data file that Git ignores: name that here. **Without `reads` it runs every time**, because nobody knows what else it opens. `reads: []` says "nothing else", and then its pass is kept |

Node's own test runner can report both top-level `test()` calls and suites made with `describe()`. Give the JUnit reporter its destination so the XML goes into the file fastgate reads. For example, in `.fastgate/boundaries/node.yaml`:

```yaml
paths: [src/**, tests/**, package.json]
custom:
  unit:
    type: test
    run: [node, --test, --test-reporter=junit, "--test-reporter-destination={junit}", tests/unit.test.mjs]
    report: junit
    reads: []
```

It takes these of a group of tests too, with the same meaning: `description`, `when`, `recipes`, `resources`, `after`, `looks`, `writes`, `request`, `env`, `args`, `container-images`, `root`, `wrap`, `limit`, `case-limit`, `parallel` and `reuse`. `parallel: true` means that it uses the threads in `$FASTGATE_LEASE_THREADS`. With `each` it runs for several files side by side, unless `parallel` is `false`.

- `fastgate run` takes all of them but those with `when: asked`. `--only lint` takes those with `type: lint` or `format`, `--only types` those with `type: typecheck`, `--only tests` those with `type: test`, and `--only checks` those with `type: check`.
- With `paths: ["src/**"]`, a tool that lists files decides whether to check a link under `src`. A formatter that takes file names gets links to files. A change to the link or its target invalidates the pass. If a file the tool reads through a folder link falls outside the recorded inputs, expect the check to run again.
- Ruff, mypy and oxlint may add fields to their JSON reports. A missing required field or an unknown severity still means fastgate could not read the result.
- A `custom` lint does not stand for a built-in one that the project also has: a changed Python file that Ruff should have seen still stops the run (FG9016). Name such files in `lint.except`, or write `lint: false`.
- It must not edit files. Run the tool's fix command yourself.

## What a change runs

A run over a change, such as `fastgate run --delta main`, takes these:

1. Every check whose boundary holds a changed file, and those of the boundaries that use it, at any distance.
2. Every check that counts the file in another way: by its `reads`, by a command that names it, as settings of its test tool, or through a recipe or a service.
3. Everything with `when: always`, when a lockfile or a toolchain file of the main folder changed.
4. Within a group of Rust or Go tests, only the packages that the change reaches.
5. For a file of the config: the checks that use the boundary, the recipe or the service in it. For any other file in `.fastgate/`, every check. Those whose settings are still the same answer from their pass.

`fastgate run --delta` also takes every check that was not green when it last ran in this checkout, also after you commit. It asks only for what was red: a group of Rust tests for those packages, and a linter over changed files for those files. A green run over at least as much ends this. A check with `when: asked` stays out. A run of tests alone takes none for an older failure.

`fastgate plan --explain <path>` says what one path runs, and `fastgate why api.unit --delta main` says why. A file that no check counts runs nothing.

## Languages

`.fastgate/languages/<language>.yaml` holds what is the same for every boundary of the language. Every file may be missing. All options: `templates/complete/languages/`.

**`tools`** says which tool, where there is a choice, or which version. Python, TypeScript and JavaScript take it:

```yaml
# .fastgate/languages/typescript.yaml
tools:
  lint: oxlint@1.30.0       # another version stops the check
  test: bun                 # vitest, jest, bun
```

Without a version any one runs, and its version counts for the pass. The test tool takes no version here: pin it in the project's packages. A tool that lies in another package, where fastgate does not look, is a `custom`.

`case-limit` stands in each of them: how long one test of this language may take.

### Rust

| Key in `rust.yaml` | Meaning |
|---|---|
| `all-targets`, `no-deps` | clippy looks at tests and examples; it leaves out other people's packages. Both `true` |
| `build-type` | Cargo's profile: `dev` (normal), `release` or your own |
| `target-dir` | Cargo's build folder. Write it only when something needs the build at a fixed path: it switches the shared folders off. `ram.budget` still serves it inside the checkout |
| `share-builds` | `auto`: worktrees take turns on build folders in fastgate's home, so a new one does not compile the outside packages again. `true`, `false` |
| `profile` | how tests are compiled: `opt-level`, `debug` (normal `0`), `incremental`, `codegen-units`, `split-debuginfo`, and the same under `dependencies` and `package.<name>`. `debug: project` takes the value of `Cargo.toml` |

- Commit `Cargo.lock` (FG6020). `rust-toolchain.toml` is not needed, but an exact release in it, with clippy and rustfmt, gives every computer the same findings (`02_config.md` § Which Rust a run uses).
- A warning of clippy is red. One clippy run answers lint and type check, so Rust needs no `typecheck` of its own. Another system does: `lint: { also: { wasm: { platform: wasm32-unknown-unknown } } }`, with its standard library installed (`rustup target add`).
- A snapshot or fixture is counted for the package that it lies in, and for those built from it. When another package reads it, write `reads` in the group.
- Groups with the same settings share one build. A group with other `features` builds alone. When two groups test one package with different features, fastgate keeps their final programs in separate folders. It shares intermediate builds when Cargo supports a separate build folder. An older Cargo can build the dependencies once per variant. To start a helper, use Cargo’s path, such as `env!("CARGO_BIN_EXE_app")`. A fixed path such as `target/debug/app` can point to another build.
- `fastgate why api.unit` names the other checks whose packages shared the build when the pass recorded them. For a missing dependency feature use `fastgate improve` and try the package separately as described in `19_analyze.md`.
- A `custom` or a recipe that calls Cargo itself does not see `rust.yaml`. Say what it needs in its `env`, such as `CARGO_PROFILE_TEST_DEBUG: "0"`.
- A second Cargo workspace in the project, with a `Cargo.lock` of its own, is a boundary of its own.

### Python

| Key in `python.yaml` | Meaning |
|---|---|
| `tools` | `lint`: ruff. `typecheck`: `mypy` or `ty`. `test`: pytest |
| `mypy-incremental` | mypy keeps a cache of its own. Normal `false`; leave it off where a tool writes files with old times |
| `split` | the test files run in several groups side by side. Normal `true`. `false`: one process, for tests that share something |

- In `setup.cfg`, fastgate reads mypy settings under `[mypy]`, `[mypy-…]` and inherited `[DEFAULT]`. A `plugins` line under `[coverage:run]` belongs to coverage. A mypy plugin still stops the check because fastgate cannot verify what it loads.
- Keep Ruff's `E902` enabled so an unreadable file fails the check. To ignore a style rule use `lint: { flags: ["--ignore=E501"] }`. Adding `E902` to an ignore list in `flags`, even for one file, stops the check.
- **fastgate has no format check for Python yet.** A `custom` runs it: `ruff-format: { type: format, run: [uv, run, --no-sync, ruff, format, --check, src, tests], reads: [] }`.
- fastgate finds `.venv` from the code's root up. A folder named `.env` is never opened, so do not name a virtual environment so.
- To load a pytest plugin early, give the group `flags: [-p, my_plugin]`. The module must be installed in the test environment.
- With pytest-xdist, `fastgate run api.unit --filter tests/api` keeps the group's collection arguments. When the filter names files or folders, each worker skips files outside those places and runs every test pytest finds inside them (linked files, doctests and collection hooks too). By a test's name, each worker loads every file and then keeps the tests that match.
- A pytest group starting on one thread can hand waiting files to another worker when another group finishes. This takes a previous run showing enough work for two workers. Files stay whole. A recorded dependency on file order keeps the lone worker on its own.
- Each group of files keeps the project's order. A test that fails only beside others is run again with the files it passed with.
- **`split: false` runs one test after another,** on one thread. For workers of pytest-xdist write `flags: [--numprocesses=auto]` in the group: it starts one for each thread that the check gets, and the check gets no more threads than it has tests, or than a filter leaves tests or files. A number, such as `--numprocesses=4`, starts four, on four threads, on every computer. So write `auto`. The same words count in `addopts` of the project's pytest settings and in `PYTEST_ADDOPTS` of the group's `env`, and `flags` win over both.
- pytest runs many tests in one program, so `refresh: each-test` is an error here. Write `refresh: true`, or let a fixture make a copy for each test or for each worker (`18_resources.md` § PostgreSQL).

### TypeScript and JavaScript

| Key in `typescript.yaml` | Meaning |
|---|---|
| `tools` | `lint`: oxlint. `format`: oxfmt. `typecheck`: `bun` or `tsc`. `test`: `vitest`, `jest` or `bun` |
| `runtime` | what runs Vitest: `node` (normal) or `bun` |
| `bunfig`, `isolate` | for `bun test`: its settings file (from the folder where the tests run), and globals of its own for each file (normal `true`) |

A JavaScript boundary takes these too. `javascript.yaml` holds only what differs there. JavaScript has no type check.

- With Bun 1.5 or newer the type check runs as `bun check`, which is several times faster than `tsc`. It stays on `tsc`, and FG9018 says why, when no such Bun is there, the project pins another one, or the `tsconfig.json` has `references`. `typecheck: tsc` under `tools` keeps `tsc`.
- An automatic type check needs `tsconfig.json` at the boundary root or above it in the repository. If only a nested project exists, a run names the missing file and leaves types unchecked. `fastgate run --only types` with no checks exits 3 with FG9014. Use `typecheck: { project: web/src/tsconfig.json }` to check that project. An explicit `typecheck: true` or `tools: { typecheck: tsc }` still starts the tool, so a missing project can fail the check.
- **A `tsconfig.json` with `"files": []` and `references`,** as in a new Vite project, stands for the projects that it names. Each has a type check of its own, such as `web.typecheck-app` for `tsconfig.app.json`, and nothing is built. A `project` in the config wins.
- Vitest must be 3 or newer, Jest 29 or newer. Run an older one as a `custom`.
- Leave the reporter, the number of workers and the snapshot mode out of `flags`, because fastgate sets them. A missing snapshot is red. Update snapshots with the tool itself.

### Go

`go.yaml` has `trimpath`: leave the folder's path out of the build, so that worktrees share it. Normal `true`. Write `false` when tests find their files through `runtime.Caller`.

- Go links test programs in a short, private folder on disk shared by the project’s worktrees, so tests calling `t.TempDir()` can reuse their saved results. If another project owns that short name, Go uses the longer project folder. If a long home path still puts a socket over the system limit, set `env: { GOTMPDIR: /work/go-tmp }` to a short, private directory you created for that project. A nonempty value in the project or the shell wins. You clean that folder yourself.
- Go's flags go in `env`: `GOFLAGS: "-race -tags=integration"`. A group takes `packages`, and no `flags`, `only` or `except` yet; `-run` and `-skip` in `GOFLAGS` do nothing. To run some tests by name, write a `custom`.
- On a repeat such as `fastgate run api.unit` after editing a fixture, packages that can start other programs may run with `-count=1` alongside the rest. A new worktree sharing the module's Go cache can try this on its first run if another worktree saw both kinds of package. The current `go list` still decides which packages run fresh. Each worktree keeps its own lists of opened files.
- The two commands share the group's threads. Their log lines can interleave. A cold build, a single thread, a filter, or flags such as `-p`, `-failfast` or `-cover` keep the original order. A source-only `--delta` run can still leave unaffected packages to Go.
- For lint write a `custom` with `go vet`, as the template `go` does.

### C and C++

| Key in `c.yaml` | Meaning |
|---|---|
| `preset` | a configure preset of `CMakePresets.json` |
| `configure` | `flags`: more words for the configure call, such as `-DBUILD_TESTING=ON`, without `-B` and `-S`. `reads`, `looks`: what a program opens while CMake is configured. Name all that it opens or nothing: with none, an edit to any file configures again, and with some, only an edit to one of those does |
| `build-type` | `Debug`, `Release` |
| `share-compiles` | worktrees share compiled files. Normal `true`. `false` when a test opens files through `__FILE__` in a header |

- The tests run with CTest, in a build folder of fastgate's own. `flags` in a group are words for CTest: `[-LE, slow]`.
- In one run, a `custom` command such as `ctest --test-dir build` takes turns with `cmake --build build` or `ninja -C build`. Two CTest readers can run together. Use an explicit folder that fastgate can resolve from the command. A script or a preset can hide the folder.
- A project that lists no test is red. Mostly an option turns them on: `configure: { flags: [-DSHOP_BUILD_TESTS=ON] }`.
- Tests run side by side. Give one that can't `RUN_SERIAL` or `RESOURCE_LOCK` in CMake.

### C#

`csharp.yaml` has `build-type`, such as `Release`. A group names its project: `project: tests/Shop.UnitTests/Shop.UnitTests.csproj`.

- Under Microsoft.Testing.Platform each test project needs xunit v3 or the package `Microsoft.Testing.Extensions.TrxReport`. Without it the group counts as one test.
- Commit `packages.lock.json` when a version floats, because the group keeps no pass without it.
