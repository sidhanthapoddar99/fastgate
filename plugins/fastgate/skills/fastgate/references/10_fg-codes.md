# Fix a run from its FG code

Every error and warning has a code, such as `FG6021`, with its cause, its place and a next command:

1. Read the cause first: `error[FG6021]: <cause>`. When a tool ended without a result, the cause ends with the tool's own error.
2. Inside the project, run `fastgate explain <code>` for what the code means and its fix. `fastgate explain` alone lists every code.
3. Read the log for the rest. `fastgate last --failed` names the log of the latest failed run.
4. Fix, then run the same command again.

## Codes that need more than `fastgate explain`

A code that is not here has its whole fix in `fastgate explain`.

| Code | Exit | When you see it | Do this |
|---|---|---|---|
| FG1015 | 3 | `fastgate tui` has no terminal | An agent never opens the live view. Read `fastgate status --machine --json` instead |
| FG1017, FG1018 | 1 | `fastgate drift` found a weakened test, or repeated fixes that keep growing one folder | Read the line it names. Restore the test or its bound, or say in your reply why the change is right (`03_commands.md` § `fastgate drift`) |
| FG1027 | 3 | `fastgate update` found no such release for this system | Without a version it takes the newest release that has a file for this system. To ask for one release, name it: `fastgate update 0.3.2` |
| FG1028 | 3 | the releases could not be read | The cause has `curl`'s words. Check the network and the proxy. When GitHub answers 403 or 429, wait, or ask the user for a `GITHUB_TOKEN` |
| FG1029 | 3 | the download is not the program the release names | Run `fastgate update` once more. If it fails again, tell the user, and do not install the file by hand |
| FG1030 | 3 | a run is active, so fastgate was not updated | Wait until `fastgate queue` shows no run, then update again. Never end another session's run for it |
| FG1031 | 3 | the installed program could not be replaced | The cause says which: its folder cannot be written to, so ask the user; another update is running, so wait for it; or it is a development build, which `install.sh` replaces with a release. `fastgate update --help` has the command's forms |
| FG1032 | 3 | the export could not be written | The cause names the folder or the file: no Downloads or home folder, no room, or a store that could not be read. Give a folder that can be written to with `fastgate export --to <folder>` |
| FG2018 | 2 | a key stands in a file that may not hold it | The cause names the file the key belongs in. Machine settings such as `[ram]`, `[db]`, `[reserve]`, `retention.old-builds-after-days` and `retention.old-builds-keep` go only in the home's `fastgate.toml`, which is the user's: ask before you edit it. `02_config.md` § Which file takes which key |
| FG2038 | 2 | `--set` names a key it cannot set, or a project file sets `[reserve]` | `--set` takes the keys in `02_config.md` § Where the config lives, and of the machine's settings only `reserve.cpu`, `reserve.memory` and `reserve.memory-floor`, for one command. Keep `[reserve]` in the home's `fastgate.toml`, and change it only on the user's word (`06_queue-and-status.md` § Limits for one project or target) |
| FG2043 | 2 | no project file | Use `--dir` to start in the right project or run `fastgate init` at its root. Machine commands work outside a project |
| FG2047 | 2 | invalid boundaries | Check each target’s `boundary`, the boundary names and `uses` links. See `02_config.md` § Boundaries, filters and warnings |
| FG2053 | 2 | a boundary's file does not fit | Keep each boundary and each target in one file, `.fastgate/boundaries/<name>.toml`. Remove a `boundary` key from a target there, put project-wide settings in `fastgate.toml`, and move any other file out of the folder. See `02_config.md` § Boundaries, filters and warnings |
| FG2054 | 2 | fastgate cannot read a `.fastignore` file | Check the named file and line. Keep the file outside `.fastgate/`. See `02_config.md` § Paths every boundary leaves out |
| FG2055 | 3 | `fastgate check --reads` watched nothing | Only Linux can watch file opens. On Linux, the cause says why: the watch could not start, the target did not start, or its pass key could not be made, such as an uncommitted config |
| FG2057 | 2 | old layout or ignore keys removed in 0.4.2 | Review `fastgate config migrate --dry-run`, run `fastgate config migrate`, then `fastgate check`. Commit the affected files together. See `02_config.md` § A project with the older layout |
| FG2058 | 2 | a local file changes what a commit's gate runs | A warning from `gate --exact` and `fastgate merge`: `fastgate.local.toml` or `.fastgate/local/` defines or changes the targets, boundaries or `[gate]` settings it names, which the commit does not hold. Move the change into the committed config, or out of the local file before the merge |
| FG4015 | 2 | a `data-readers` entry names a file, a package or a test that is not there | The files or the test moved, or were removed. Correct the entry: `02_config.md` § Which packages a changed data file runs |
| FG4016 | 2 | the reads table `.fastgate/reads.toml` does not fit the project | A glob matches no file, or an entry names a package or a program that is not there. Correct the entry, or remove it: `04_reuse.md` § The reads table. As a warning: a package with a build script or a proc macro, or a Go package with cgo, SWIG or assembly, needs an entry of its own, even an empty one, before the table narrows a target that builds it; doctests whose reads fastgate cannot list keep the table from narrowing a target that runs them, and a target whose doctests may read a file its scan cannot find keeps no pass |
| FG6020 | 3 | the cause quotes Cargo: `cannot create the lock file … because --locked was passed` | `Cargo.lock` is missing. Run `cargo generate-lockfile`, then `git add Cargo.lock` |
| FG6020 | 3 | the cause quotes rustup: `toolchain '…' is not installed` | `rust-toolchain.toml` pins a release this machine lacks, and fastgate never installs one. Run `rustup toolchain install` in the project, then run again |
| FG6021 | 3 | the runner wrote no report | Fix what the tool says at the end of the cause, such as a syntax error in its config. A `command` with `junit = true` must write its report to `{junit}`. One that runs far over its `budget` is stopped before it writes a report |
| FG6022 | 3 | the runner failed, but every case passed | Something failed outside the cases, such as a crash after the report or a process left running. The cause ends with what the tool said |
| FG6024 | 3 | a program could not start | Install the tool that the cause names. When the cause names a version manager's stand-in, set the tool's version there |
| FG6024 | 3 | `--log` names a path outside the home's `logs/` folder | Leave `--log` out, or name a path below that folder |
| FG6024 | 0 | a warning about scratch folders of other runs | Nothing. The next run tries to remove them again |
| FG6024 | 3 | `pytest-xdist requires the full test selection` | A pytest target with `worker-urls-env` runs its whole suite. Run it without `--filter` or `--case`, and with no current `[[skip]]` entry for it |
| FG6025 | 3 | a prerequisite failed or the shared preparation could not be verified | From 0.4.2, check the step log for a timeout or read the changed paths in `fastgate why <target>`. Leave correct outputs untouched. See `02_config.md` § Where a step's files go |
| FG6027 | 3 | a target's command or a step left a process running when it ended, so fastgate killed it, or the run stopped before every case ended | Make the command or step wait for every process it starts, because a process left behind can change what the next test reads. A service a step starts must run outside the step's processes, such as a container. The log names each killed process. On Windows, fastgate ends and logs a lone MSVC telemetry helper only when it can verify that the same build's `link.exe` started `vctip.exe` and the Job then emptied |
| FG6031 | 3 | fastgate cannot start its memory guard | In CI, follow `09_wiring.md` § In CI. On a person's machine, ask the user, because user systemd is broken there |
| FG6036 | 3 | a file of a reused target changed during the run | `04_reuse.md` § How fastgate checks itself |
| FG7001, FG7002 | 3 | Docker is not there, or a Docker command failed | A database suite needs Docker on Linux. Ask the user to start Docker; never start or reconfigure it yourself |
| FG7007 | 3 | the database template could not be built | Read the migration's output in the notes. `build-template` runs with almost no variables, so a script that reads `DATABASE_URL` needs `build-env = { DATABASE_URL = "{url}" }` (`02_config.md` § A fresh database for each case) |
| FG7017 | 3 | the test server has no free connection | Other runs hold them: wait, then run again. Only the user raises `[db] max-connections`, in the home's file |
| FG7019 | 3 | a test's variable names a database other than its copy | A configured variable, such as a written URL, `PGHOST` or `PGDATABASE`, points somewhere else. Write the URL with a placeholder in the database's `env`, such as `{ TEST_DATABASE_URL = "{url}" }`, so it names each case's copy |
| FG8006 | 2 | a request inside a run, such as a target's `fastgate queue exec`, asks for more threads than the run holds | A run's grant never grows to meet such a request. Ask for fewer threads, or a range such as `--threads 1-4` (`06_queue-and-status.md` § Run another command in the queue) |
| FG8011 | 3 | `the gate could not lock the checkout` | Another gate or run works in this checkout. Wait for it to end |
| FG8011 | 3 | `fastgate check --reads` inside `fastgate queue exec`, for a target with pytest worker databases | Run the audit on its own, not inside `queue exec`, because the worker servers need a grant of their own |
| FG8011 | 3 | `the admission deadline expired` | The target's `timeout` ended while the run still waited in the queue. Run again when `fastgate queue` shows room |
| FG8024, FG8027 | 3, 1 | the run was stopped for memory, or a job hit its memory limit | `06_queue-and-status.md` § How memory is asked for. Most often, run the same command again |
| FG9004 | 3 | `requires an exact installed release in rust-toolchain.toml or rust-toolchain` | Set `channel` in the toolchain file rustup reads for the unit's folder to one exact release, such as `"1.100.0"`, and install it. In each folder rustup reads `rust-toolchain` before `rust-toolchain.toml`, and the nearest folder with either wins |
| FG9004 | 3 | `tool output passed its limit of 8.0 MiB` | One unit's tool printed more than the 8 MiB each unit's report may hold. Other units have their own allowance, so only this unit is affected. Split it into smaller units, such as one per package |
| FG9004 | 3 | `could not read the locked Cargo workspace of <manifest>: <Cargo's last error line>` | A Clippy or rustfmt unit asked Cargo for that manifest's workspace, offline and locked, and Cargo failed. The text after the colon is Cargo's own last error line, such as a member it could not load. Run `cargo metadata --format-version=1 --locked --offline --no-deps --manifest-path <manifest>` to see the rest. A vendored crate inside the workspace often needs its own `[workspace]` table, or an `exclude` entry in the parent's |
| FG9004 | 3 | `Cargo reported no package at <manifest> for <file>` | rustfmt takes a file's edition from the package of its nearest `Cargo.toml`, and that manifest has none, such as a bare `[workspace]`, or Cargo did not list it. Set `edition` in a `rustfmt.toml` beside the file, or give the unit `--edition=` |
| FG9004 | 3 | any other cause | fastgate could not read the tool's output. When the tool failed, the cause ends with the last line it wrote to stderr, without colour codes and with secrets and URL passwords shown as `[redacted]`. Run the tool by hand to see the rest. Until it is fixed, check that tool in the project's own gate |
| FG9013 | 3 | `permission denied at <path>` | Lint or typecheck could not scan a path for changes. Grant read access, or add an anchored `.fastignore` rule such as `/pgdata/` if no check needs the folder |
| FG9014 | 3 | the config has units for the rung, but no change can select one; or `fastgate gate` found no unit at all for its lint or typecheck rung, and, for typecheck, no default lint Clippy unit; or a `--all` gate's typecheck rung has no unit and the lint Clippy pass did not reach it; or a lone `fastgate lint` or `typecheck` selected a command unit, or found no unit | Give a unit `follows`; or add a unit, or write `without = ["lint"]` under `[gate]` when the project has none on purpose. For a command unit, run `fastgate gate`, which runs it |
| FG9015 | 3 | `native reports passed the unit's limit of 20000 findings` | One unit reported more findings than one unit's report may hold. Fix the findings in part, or split the unit into smaller ones |
| FG9016 | 3 | the gate's lint or typecheck rung did not cover a changed source file (`03_commands.md` § `fastgate gate` lists the kinds) | Each such file needs a native unit that checks it and passes on every rung the gate runs, and a command unit never counts. `fastgate check` names the unit to add (FG9017). Add the missing unit, such as Clippy with `rung = "lint"` for Rust, which from 0.4.3 covers both rungs, or mypy or ty beside Ruff. Give it `follows`, so the change selects it. A Rust file that no `mod` line reaches is never covered: wire it in or delete it (`03_commands.md` § `fastgate gate`). From 0.4.3, a gap the project accepts on purpose goes in `[gate.without-paths]` (`02_config.md` § Lint, format and typecheck units) |
| FG9018 | 3 | `cannot be checked: a transform plugin in tsconfig needs a patched TypeScript` | Install ts-patch in the project, so its own tsc runs the plugin, or remove the plugin. Neither bun check nor an unpatched tsc reports its errors |
| FG9019 | 3 | `do not fit in what is left of the run's report` | The run keeps at most 100,000 findings in 8 MiB of written report across its units. The named unit is shown as not run, without its findings, while clean units still pass. Its stored pass is still dropped, as for any failure. Run fewer units at a time, such as one boundary, or fix the other units' findings first |

## Warnings

`fastgate explain` prints exit 2 or 3 for these codes, but as warnings they keep the run's exit code:

| Code | Meaning | Do this |
|---|---|---|
| FG2026 | Git tracks `fastgate.local.toml` or a file in `.fastgate/local/`, or does not ignore that folder | `git rm --cached` the file, and let Git ignore it: `.fastgate/.gitignore` with the line `local/` |
| FG2042 | a `[[skip]]` entry is over, so its case runs again | Remove the entry, or ask the user for a later day |
| FG2044, FG2045 | the starting folder is outside all boundaries or the selection is elsewhere | Verify the checkout and selected names before accepting the result |
| FG2046 | tracked source lies outside every boundary | Add missing paths to the right boundary |
| FG2048 | a test opened an ignored file that no input names, and its content is now part of the pass | Restore it with a `!` rule in `.fastignore` if tests need it. Exclude it only if no check depends on it. See `04_reuse.md` § What counts as a change |
| FG2049, FG2050 | tracked docs match default ignores or an include restores a default-ignored file | Check the docs tests read and the real inputs under `02_config.md` § Warning switches |
| FG2051 | some ignored files could not be watched while the test ran | Name the files tests read in `include`. The pass is still stored |
| FG2052 | open observation is unavailable on this platform | Check the committed paths, includes and reads. See `04_reuse.md` § What counts as a change |
| FG2056 | `fastgate check --reads` could not watch every folder or classify every read | Check `reads.gaps`. A missing watch can hide reads. Files in `reads.unclassified` may already count |
| FG2059 | fastgate 0.4.2 or later detects a Git rule hiding a known project config file | Remove the Git ignore rule or force-add the file with `git add -f -- path/to/file` and commit it. An untracked `.fastignore` hidden by Git is inactive. Other hidden files may go unnoticed because fastgate checks only known paths. Keep `.fastgate/local/` ignored |
| FG4010, FG4011, FG4013 to FG4015 | a rule or a glob does not fit the files | `02_config.md` § `fastgate check` |
| FG4023 | two test targets have the same runner, folder, tests and settings, so a run of both runs each test twice | Put `covered-by = ["<the other target>"]` on one of them, or remove it |
| FG4024 | A program name is computed. The pass includes the whole checkout | Use a literal command or disable reuse if it needs external state |
| FG4025 | A file or word in `cache.data-names` went away | Check the declaration against the script and remove stale names |
| FG6043 | A project driver selects the files | Use the native runner to reuse passes |
| FG6044 | Extra Bun arguments can change the file selection | Remove `args` and use `bunfig` for a custom config |
| FG6016 | on a `pytest` or `cmake` target, a test passed only alone or in the project's order. On any other target this is an error, exit 1 | `07_flaky-and-slow.md` |
| FG6035 | `share-builds = true`, but the run built in its own folder | Nothing. The result is right |
| FG6042, warning | a fresh run stored its pass and left ignored files or empty folders that the pass counts, so the next run starts the target again | If no test reads what a run leaves there, add the suggested path to `.fastignore`. If the target writes them, declare them in `rewrites`. A run whose new files `rewrites` all declares stores its pass for the files as it left them and warns of nothing. See `04_reuse.md` § Files a run writes |
| FG6039 | a `[[skip]]` entry names no case of its target | The test was renamed or removed. Correct the entry or remove it |
| FG6037, FG6038 | a stored pass did not hold, or cannot be kept | If the target alone writes the files named, commit the `rewrites` line the message prints; it takes globs. Otherwise `04_reuse.md` § How fastgate checks itself |
| FG8035 | the run filled its memory limit with files | Nothing. The result is right, and its pass is stored. If a test skips itself after an error, read the log |
| FG9017 | From 0.4.2, `fastgate check` warns when a unit checks a language on one of the lint and typecheck rungs, and no unit on the other rung checks the same folder, so the gate would stop with FG9016 at the first edit to such a file. From 0.4.3 a default lint Clippy unit covers typecheck itself and gets no warning, and a file that `[gate.without-paths]` leaves unchecked on the other rung counts for none | Add the unit the warning's note shows (`02_config.md` § `fastgate check`) |
| FG9020 | From 0.4.3, `fastgate check` warns when a `[gate.without-paths]` glob matches no tracked file | Fix the glob's spelling, or remove it if the files are gone |
| FG9018 | fastgate 0.4.2 or later explains a fallback to tsc or warns that Bun may report different errors | Install Bun 1.5 or later, or match the project's Bun pin. To keep tsc on purpose, write `checker = "tsc"` under `[typescript.typecheck]` |
