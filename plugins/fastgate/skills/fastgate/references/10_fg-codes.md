# Fix a run from its FG code

Every error and warning has a code, such as `FG6021`, with its cause, its place and a next command:

1. Read the cause first: `error[FG6021]: <cause>`. When a tool ended without a result, the cause ends with the tool's own error.
2. Run `fastgate explain <code>` for what the code means and its fix. `fastgate explain` alone lists every code.
3. Read the log for the rest. `fastgate last --failed` names the log of the latest failed run.
4. Fix, then run the same command again.

In a message, a *target* is a group of tests or a `custom`, a *unit* is a lint, format or type check, and a *step* is a block of a recipe or a command of a service.

## Codes that need more than `fastgate explain`

A code that is not here has its whole fix in `fastgate explain`.

### The config

| Code | Exit | When you see it | Do this |
|---|---|---|---|
| FG2018 | 2 | a key stands in a file that may not hold it | The cause names the file where it belongs. The settings of the computer go only into `~/.fastgate/fastgate.yaml`, which is the user's: ask before you edit it (`02_config.md` § The computer's settings) |
| FG2038 | 2 | `--set` names a key that it can't set, or a project file sets `reserve` | Of the computer's settings `--set` takes only `reserve.cpu`, `reserve.memory` and `reserve.memory-floor`, for one command |
| FG2041 | 2 | a line of `.fastgate/skip.yaml` is for a group whose tool can't leave one test out | Ask the user, then skip the test in its own code (`02_config.md` § Skip one test until a day) |
| FG2043 | 2 | no project here | Use `--dir` to start in the right project, or run `fastgate init` in its main folder |
| FG2047 | 2 | a boundary, a name or a link does not fit | Correct the file and line that it names (`20_boundaries.md`) |
| FG2054 | 2 | a `.fastignore` can't be read | Correct the line. The file stands outside `.fastgate/` |
| FG4010, FG4014 | 2 or a warning | a glob or a name fits nothing | The files moved. Correct the line |
| FG4015 | 2 | a `data-readers` glob matches no file, or names an unknown package or test | Correct the glob or reader name, or remove the stale line |
| FG4023 | warning | two groups run the same tests | Keep them apart with `only` and `except`, or remove one |

### A run

| Code | Exit | When you see it | Do this |
|---|---|---|---|
| FG5010 | 3 or a warning | the store in fastgate's home can't be opened, for example because the disk is full | Free some space there. As a warning, the result stands and is only missing in the history |
| FG5020, FG5021 | 3 | something could not be checked for known vulnerabilities | Each line names what settles it, most often `fastgate vulnerabilities refresh`. Never report the project as safe while one is left |
| FG5022 | 1 | a package has a vulnerability as bad as `fail-on` | Move to the version that the line names. Where that is not possible yet: `02_config.md` § Known vulnerabilities |
| FG6011 | warning | a test passed over `case-limit` | The pass counts. Check its usual time with `fastgate times --slowest 10` before changing the limit |
| FG6013 | 1 or a warning | the group selected no cases, or CTest listed none | If `programs: [doc]` names only packages without doctests, such as a lone `cdylib`, remove the doctest group. Otherwise check the selected packages and filters. |
| FG6020 | 3 | `cannot create the lock file … because --locked was passed` | Run `cargo generate-lockfile`, then `git add Cargo.lock` |
| FG6020 | 3 | `toolchain '…' is not installed` | fastgate never installs one. Run `rustup toolchain install` in the project |
| FG6021 | 3 | the tool wrote no report | Fix what the tool says at the end of the cause, such as a syntax error in its settings. A `custom` with `report` must write its report to `{junit}` |
| FG6022 | 3 | the tool failed, but every test passed | Something failed outside the tests, such as a crash after the report |
| FG6024 | 3 | a program could not start | Install the tool that the cause names, at the version that the project pins. When it lies in a folder whose path holds `.env`, fastgate never opens it: rename that folder, such as a virtual environment to `.venv` |
| FG6024 | 3 | it can't start in its `root`, because the folder does not exist | Let a recipe make the folder, or correct `root` |
| FG6024 | 3 | a service did not start, or did not become ready | `18_resources.md` § When a service fails |
| FG6024 | 3 | on macOS: a service with `background: true` has a `refresh` with a `cleanup` | Start it with `run` and `cleanup` instead, or take `refresh` out (`18_resources.md` § On a Mac) |
| FG6025 | 3 | a recipe failed, or nobody can say what it did | Read its log for the error or the time limit. When the cause names a changed path: name it in `writes` of the block that makes it, or stop the other program that writes it (`21_recipes.md` § Traps) |
| FG6027 | 3 | a command left a process running | Make it wait for everything that it starts. A server belongs into a resource. The log names the program |
| FG6030 | 2 | a `--filter` or `--case` fits no test, or no chosen check can take it | Read the names in the message, in `fastgate last` or in the log. A check that runs as one command has only its own name: leave the filter out, or name the check |
| FG6031 | 3 or warning | the memory guard does not run here | With `FASTGATE_GUARD=off` and no swap, the warning confirms the setting. An error means the required guard could not start or fastgate could not verify that swap is off. In CI see `09_wiring.md` § In CI. On a person's machine ask the user before changing anything |
| FG6034 | warning | a failed check lost an input or its contents changed, or a shared build's inputs or compiler changed | Run again to test the current code. A new file alone does not date a failed result |
| FG6036 to FG6038, FG6042, FG2048, FG2051 | 3 or a warning | a file changed or was read behind a pass | `04_reuse.md` § How fastgate checks itself and § Files that a run writes |
| FG6039 | warning | a line of `.fastgate/skip.yaml` names no test | The test was renamed or removed. Correct the line or remove it |
| FG6045 | warning | the shell chose another Rust than `rust-toolchain.toml` pins | The pinned one ran. `02_config.md` § Which Rust a run uses |
| FG6048 | warning | a recipe has no `writes`, so it and each check behind it run every time | Name the files that it makes in `writes`. Commands that make no files are a `custom`, not a recipe. `21_recipes.md` |
| FG6049 | warning | fastgate could not write down what a recipe read and made, often because it is too many files | Name fewer in its `reads` and `writes`, or leave some out with a `!` line. Until then it may run again for nothing |
| FG6050 | warning | Jest reported every file and warned about open handles. After three more seconds fastgate asked it to exit with its own result | Check teardown for timers, servers and connections. For example, run `npx jest --detectOpenHandles` in the package. An incomplete report or a failed coverage check still fails |
| FG6923 | advice | a test group writes a lot in each run | `19_analyze.md` § What the tests themselves cost, then `../optimizations/12_tests-that-keep-their-pass.md` § Write little |
| FG6924 | advice | each edit of one Rust package builds it and many packages that use it again | `../optimizations/08_rust-builds.md` § A package that many use |
| FG6925 | advice | a check misses its pass because something beside the files changes | `../optimizations/12_tests-that-keep-their-pass.md` § Take nothing from the shell |
| FG6926 | advice | a recipe changes files that no test opens, and the tests run again | narrow `reads` as it says, then `../optimizations/02_recipes-that-copy-everything.md` |
| FG6927 | advice | no pass of a check can count, for the same reason in every run | write what the message says, such as `container-images` or `reads`. `04_reuse.md` has each reason |
| FG6928 | advice | a RAM cache limit is set, and the project's Rust builds never use it | change the setting that it names, such as a `target-dir` outside the checkout. `06_queue-and-status.md` § RAM cache on Linux |
| FG6929 | advice | Rust builds write heavily, and no RAM cache limit is set | show the user the line that it proposes. Only the user sets it |
| FG6930 | advice | Cargo builds a Rust package again though no file changed, because it watches Git | `../optimizations/08_rust-builds.md` § A package that watches Git |
| FG6051 | warning | a Rust test program changed between its build and a listing or case. The warning names the first five affected starts and counts the rest | Results can mix builds even if all tests passed. Once the other build ends, rerun the affected group, for example `fastgate run api.unit --no-cache` |
| FG6052 | 3 | a Rust test failed beside extra tests and passed without them, and the group could not run once more by itself | Run the same command again. It runs without extra tests now. Then repair the cause: `07_flaky-and-slow.md` § Tests that fail only when many run at once |
| FG8006 | 2 | a `fastgate queue exec` inside a run asks for more threads than the run holds | Ask for a range, such as `--threads 1-4` |
| FG8011 | 3 | every test needs an explicit request | Keep a default group. A run with no tests at all can pass, but it cannot silently leave out every configured test |
| FG8011 | 3 | a worker report could not be relayed | Run the named check alone, for example `fastgate run api.unit`, then read `fastgate last`. A partial or second document cannot prove a pass |
| FG8011 | 3 | `the admission deadline expired` | The `limit` ended while the run still waited. Run again when `fastgate queue` shows room |
| FG8011 | 3 | `stopped at its memory limit` | With exit 1, fix the test that it names first. Otherwise do what the note says (`06_queue-and-status.md` § Threads and memory) |
| FG8024, FG8027, FG8038, FG8039 | 3, 1 or a warning | memory | the same section. FG8038 alone needs nothing: the command ran once more by itself. Otherwise, most often: run the same command again |
| FG8036, FG8037 | 3 or a warning | a disk is almost full | Tell the user which one, free some space and run again. Do not set `disk-floor` to 0, because the command would then fail in a way that looks like a fault of the code |
| FG8040 | 3 | something in the run used another `FASTGATE_HOME` and left a service there | `fastgate resources status` names the service, and the command that ends it. Let the test end what it starts |
| FG8041 | 3 | a disk has too little free space for a new run | fastgate already removed what it may. Tell the user the disk and what the note names as the largest. `fastgate cache prune --apply` as the `next` command removes only builds that no run uses. The named folders can be somebody's warm builds, so ask the user before you delete one or run `cargo clean` there. A wait does not help, and neither does `disk-floor: 0` |

### Lint, type checks and a run of several kinds

| Code | Exit | When you see it | Do this |
|---|---|---|---|
| FG9002 | warning | no pass is kept, because a tool lies in a folder whose path holds `.env` | Rename the virtual environment to `.venv` |
| FG9002 | 3 | a tool is not there, such as `the Rust toolchain … has no clippy` | Install the project's tools. For Rust the message has the command |
| FG9004 | 3 | `tool output passed its limit` (FG9015: its limit of findings) | One check found too much. Fix a part of it first, or cut the boundary |
| FG9004 | 3 | `could not read the locked Cargo workspace` | Run `cargo metadata --locked --offline --no-deps --manifest-path <manifest>` to see why. A vendored crate often needs its own `[workspace]` table, or an `exclude` in the workspace |
| FG9004 | 3 | unverified file or unreadable line | Check the named path or the short, escaped line. Native checks strip ANSI colour codes even when a tool forces colour in CI. A finding on a real project file outside the batch, such as `.fastgate/fastgate.yaml`, fails the check with that file and earns no pass. A missing path, a link or a file outside the project still gives FG9004 |
| FG9004 | 3 | any other cause | Run the tool by hand to see all that it says |
| FG9013 | 3 | a file changed while the run went, so its parts did not check the same files, or the edit selected a check that the run did not take | Stop the edits and run it again. When a test writes the file: `04_reuse.md` § Files that a run writes |
| FG9013 | 3 | `<check> was changed while it waited in this run` (settings, Rust packages, or no longer selected) | Only that check stops; the rest of the `fastgate run` finishes. Run the named check again with `fastgate run <check>` |
| FG9013 | warning | `changed files now also select …; run again for them` | Edits during `fastgate run` reached checks outside the run's plan. Run `fastgate run --delta` again when ready |
| FG9013 | 3 | `Something is writing there` names a folder whose contents may have changed during a check | Let the writer finish, then rerun the same command. Standalone lint and type checks can retry once under the same grant if only folder times changed. A build, a recipe, a declared writer or a check keeping incremental state gets no retry. |
| FG9013 | 3 | `permission denied at <path>` | Grant read access, or name the folder in `.fastignore`, such as `/pgdata/` |
| FG9014 | 3 | `fastgate run --only lint` or `--only types` found no check of its kind, built-in or `custom` | If `init` disabled the check because there is no `tsconfig.json` here or above, name the project with `typecheck: { project: web/src/tsconfig.json }` and remove `typecheck` from `gate.without` |
| FG9016, FG9017 | 3, warning | no tool looked at a changed source file | `03_commands.md` § What a run checks. Add the tool that the message names. For a gap on purpose: `lint.except` or `typecheck.except` |
| FG9018 | 3 or a warning | bun check can't do what the `tsconfig.json` asks, or tsc ran in its place | Install Bun 1.5 or later, or write `tools: { typecheck: tsc }`. A plugin that changes the code needs ts-patch in the project |
| FG9019 | 3 | the findings `do not fit in what is left of the run's report` | Fix the findings of the other checks first, or run one boundary |
| FG9020 | warning | a glob in `except` fits no file | Correct or remove it |

### fastgate itself

| Code | Exit | When you see it | Do this |
|---|---|---|---|
| FG1015 | 3 | `fastgate tui` has no terminal | An agent never opens the live view. Read `fastgate status --machine --json` |
| FG1017, FG1018 | 1 | `fastgate drift` found a weakened test, or repeated fixes in one folder | Restore the test, or say in your reply why the change is right |
| FG1027 to FG1029, FG1031 | 3 | `fastgate update` could not read, check or install the release | Follow the cause. Do not install the file by hand. On 403 or 429 from GitHub wait, or ask the user for a `GITHUB_TOKEN` |
| FG1030 | 3 | a run is active, so fastgate was not updated | Wait until `fastgate queue` shows no run. Never end another session's run for it |
| FG1032 | 3 | the export could not be written | Name a folder that can be written to: `fastgate export --to <folder>` |
| FG1033 | 2 | the run ID fits no run, or several | Give more of it. `short_id` in `fastgate last --json` has it whole. A run is kept for `retention.history-days` |
| FG1034 to FG1036 | 2, 3 | `fastgate projects remove` found no such project, or one that is in use | `fastgate projects` lists them. Run the same command again after an interruption |
| FG1037 | 1 | A [project rule](02_config.md#project-rules) matched nothing, or a rule with `level: fail` was broken | For zero places, check the pattern and exceptions even when the level is `hint`. Otherwise fix the violation |
| FG1038 | 3 | A gap in the inspection could have changed the result | Check the reported paths and data, restore access or correct the format, then run `fastgate inspect` again |

## Warnings

A warning never changes the exit code. `fastgate explain` may print exit 2 or 3 for the same code, because it can be an error elsewhere.

| Code | Meaning | Do this |
|---|---|---|
| FG2026 | Git tracks a file in `.fastgate/local/` | `git rm --cached` it, and write `local/` into `.fastgate/.gitignore` |
| FG2029 | `--config-dir` sets `reserve`, which is ignored | Keep `reserve` in `~/.fastgate/fastgate.yaml` or override for one run with `--set reserve.*` |
| FG2042 | a line of `.fastgate/skip.yaml` is over, so its test runs again | Remove the line, or ask the user for a later day |
| FG2044, FG2045 | you stand outside every boundary, or the run went to another one | Check the folder and the names before you trust the result |
| FG2046 | source, tracked or new, belongs to no boundary. An error with `strict: [unowned-code]`, and then for data and settings too, but not for a document or a file such as `.editorconfig` or `.gitignore` | Add its folder to `paths` of the right one. With `strict`, a line in `.fastignore` will do too |
| FG2049 | a file below `docs/` is left out | `02_config.md` § Warnings |
| FG2052 | macOS and Windows can't watch which files a test opens | Look through `paths` and `reads` once. Then ask the user whether to ignore it |
| FG2055, FG2056 | `fastgate check --reads` could not watch, or not everything | Only Linux can. Else the cause says why |
| FG2058 | a file in `.fastgate/local/` changes what a run of an exact commit checks | Move the change into the shared config, or out of the local file before a merge |
| FG2059 | Git ignores a file of the config | Correct `.gitignore`, or `git add -f` the file |
| FG2061 | a service in `.fastgate/resources/` is used by no test | Name it in `resources` of a boundary, group or `custom`, or remove it |
| FG2062 | a service misses something important: `reads` (when fastgate can't see what its command opens), `cleanup`, `export`, `cleanup` under `refresh` for `refresh: each-test`, or `-p` on `docker compose` | Fix what the message names; write `reads: []` when a command opens nothing besides what it names |
| FG2063 | a build or type check with the current settings read a file that the boundary does not have, such as one that `include_str!` names or a type of another boundary | Add it to `reads`, or its boundary to `uses`. Until then a new machine checks nothing for an edit to it. After a settings change, `fastgate check` waits for evidence from a matching build. Earlier reads still select tests |
| FG2068 | a Python, TypeScript or JavaScript test imports a file of a boundary that its own does not use, or of none | Write the line that the message names, `uses` or `reads`. A pass can also record files reported by pytest, Vitest and Jest, but a fresh checkout can lack that record |
| FG2064 | a `custom` calls `ctest`, so its pass counts no header | Give the boundary `language: c` |
| FG2069 | a test file, Rust package or listed case has no group, or Vitest coverage is uncertain | Check `files`, `packages`, `only` and `except`. If the Vitest config imports `include`, compare the resolved list with the selected folders. `when: asked` for one that runs only by name |
| FG4024 | a script computes the name of a program, so the whole checkout counts | Say in `reads` what it opens (a recipe, a service, a `custom`), or write the name as it is |
| FG4025 | a name in `checks.data-names` is gone | Remove it |
| FG4026 | a tool or mise did not say its version, so no pass is stored | Repair what the message quotes. For a new clone that is often `mise trust <file>`: read the file first, because mise then runs commands that it holds |
| FG4027 | mise puts another program in place of a command | After a change to that program, run once with `--no-cache` |
| FG4028 | Cargo could not supply the dependency graph offline | The Rust group keeps all its packages. Try `cargo metadata --offline --all-features --format-version 1` in its workspace and check for missing dependencies. |
| FG8035 | the run filled its memory limit with files | Nothing. The result is right |
