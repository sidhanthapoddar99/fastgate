# Changelog

## 0.3.3

**This release changes where a project's config lives, and a 0.3.2 config no longer loads.** Run `fastgate config migrate` once in each project and commit the files. The live view says what each target of a run does and what a run used, and no test runs twice by accident.

- `fastgate.toml` holds only the settings of the whole project. Each boundary has one TOML file, `.fastgate/boundaries/<name>.toml`, named after it: its paths, `uses`, `ignore`, `env`, `wrap` and other settings, and one `[target.<name>]` for each target that tests it. A target there no longer says `boundary`.
- `.fastgate/.fastignore` holds the paths every boundary leaves out, one per line, with the rules of a `.gitignore` at the project root, `!` included.
- Gone, with no support left: `[boundary.<name>]`, `[target.<name>]` and `ignore` in `fastgate.toml` and its includes, `.fastgate/boundaries/<name>/settings` with the words `fastgate.file` and `fastgate.settings`, and `.fastgate/targets/`. A project that still has one stops with exit 2 and FG2057, which names `fastgate config migrate`.
- `fastgate config migrate` converts a project in place, also one with settings files and a targets folder. It keeps every comment, and writes nothing unless the new files set exactly what the old ones set. `--dry-run` shows the change first. A target of the old `.fastgate/targets/` gets `selection = "opt-in"`, which it had without saying so.
- fastgate does not start when a boundary or a target is defined twice, and names both places.
- `fastgate init` writes one file per boundary. `fastgate init --print` prints them all, and `init --json` has them as `boundaries`.
- `fastgate config schema --boundary` prints the JSON Schema of a boundary's file. `fastgate config schema` now covers `fastgate.toml` alone.
- `fastgate check --reads` prints its lines for the boundary's own file. In `--json`, a line's `section` is empty when the line goes at the top of that file.
- In the live view, a setting of a boundary or a target is saved in that boundary's file.
- 0.3.2 and older cannot read the new files. Update every machine and CI job that tests a project before you convert it. The stored passes of a project start again once, because the config is part of their key.

The live view:

- Details lists every target of a running run with its state (queued, building, running, passed, failed), its time so far and its usual time. The list then says `5 targets`, not `several targets`. Named limits: on macOS and Windows, and for a run of 0.3.2 or older, the view still says `several targets`.
- Details of a finished run says where its time went, the threads it kept busy on average and the share that stood idle, its memory on average and at most, what it wrote, and each target with its time, what it used and what a reused pass saved. The last runs of the same targets come after that.
- Details scrolls, with the wheel over it or with `J` and `K`.
- The mouse over a bar, a target, a last run or the machine's chart says exactly what it shows.
- A run now keeps two more numbers: the memory each target held on average and the threads the run was given. `fastgate run --json` and `status --json` have them as `average_bytes` and `grant_threads`. Runs from before say `not recorded`, and memory on average is kept on Linux only. 0.3.2 still opens the same store.
- `status --json` and `queue --json` have `targets` on a running run: the name, the state and the times of each.

No test runs twice by accident:

- `fastgate run <boundary>`, `fastgate run --all` and the full gate's test rung run the parts of a `parts` target once, inside that target. Before, they ran each part a second time on its own. They now also leave out a target whose `covered-by` names one that runs, as `--changed` did. `left_out` names each with `covered by <target>`. A target typed by its name still runs, unless it is a part of one that runs, and `--case` selects as before.
- When two targets of one run judge the same case, the run says so: `9 cases, 6 overlap`. `run --json` and `status --json` have the number as `cases.overlap`, and the live view shows it for a finished run. Both targets still run, because they can differ in features, variables or services. Named limit: a run still going on shows no overlap.
- `fastgate check` warns with FG4023 when two test targets have the same runner, folder, tests and settings, and suggests `covered-by`.
- `fastgate plan --json` has `also_owned` for each path: every other boundary that owns it, with the glob that matched.
- Two lint, format or typecheck units that ask for the same check over the same files run the tool once, and both report its result. `shared_units` in the JSON names them.

## 0.3.2

The live view and setup, rebuilt, and fastgate updates itself. 0.3.1 was never released; its changes ship here. No config change: a 0.3.0 config loads as it is.

- `fastgate update` installs the newest release in the place of the installed one, after the same SHA-256 check the installer makes. `--check` only says what there is, and a version, as in `fastgate update 0.3.1`, installs that one, also an older one. A failed update leaves the program as it was. Named limit: on Windows it installs nothing yet; it names the release's page and the file to download there.
- fastgate looks for a newer release at most once a day, beside a run that a person started on a terminal and in the live view, and says so in one line. Agents, scripts, CI and JSON output never start it or see it. `general.check-updates = false` in the machine's `fastgate.toml` turns it off.
- The live view has the same under Global, General, Updates: the daily check, a check now, and the update.
- The installer shows its download as it goes. Run by a coding agent, it asks nothing and prints what it did.
- `fastgate setup` is a set of pages with a picture for each choice: the cores tests may use, the memory Rust builds may take against the whole machine, the space for stored passes (which can be turned off), the clean-up of old Rust builds, and the theme. Each page has a row to type your own value. Arrows, WASD, hjkl and the mouse all work, and Back returns to an earlier page. Its last page opens the live view.
- Old Rust builds are cleaned by two settings: `retention.old-builds-after-days` (0 turns it off, up to 30, default 2) and `retention.old-builds-keep`, the copies of a crate kept (1 to 32, default 8). The old `clean-old-builds = false` still loads as `old-builds-after-days = 0`, with a warning that names the new key.
- The live view (`fastgate tui`) starts in its menu: the arrows go through the pages, Enter goes into a page, whose arrows move its rows, and Esc comes back out. A click opens a page or selects a row, a second click opens it, and the wheel scrolls. Because the view takes the mouse, hold Shift to select text in it.
- The live view has a Settings section where every setting can be read and changed: what is in force, Global (General, Test, Resources, Storage, Remote, Experimental and Languages), Project and Project local (boundaries, targets, rules, and the project's config files, each opened read-only), and Integrations. A setting opens in a centred box over a dimmed page.
- A setting opens in a large box that scales with the window, and its options, bars and sliders scale with it. `fastgate setup` takes the same roomier pages where the window has room.
- A Details section shows the selected run, with its time even when it failed. Analytics' tabs are chips, and the machine panel reads fastgate, in use and total.
- A boundary's settings file (`.fastgate/boundaries/<name>/settings`) is written and read as the project's own.
- The machine queue lives in `~/.fastgate/queue/`, inside fastgate's default home, not in a separate `~/.fastgate-queue/`. It stays one queue per user whatever home a run uses. A 0.3.0 and a 0.3.1 running at once on one machine do not see each other's runs, so update every checkout's fastgate together; `~/.fastgate-queue/` can be deleted once no 0.3.0 runs.

## 0.3.0

**This release changes the config, and a 0.2 config no longer loads.**

- A project now needs a `fastgate.toml`. Without one, every command except `init`, `help` and `version` stops with exit 2 and names `fastgate init`.
- Each test target names one boundary: a named group of project paths, declared as `[boundary.<name>]` with `paths`, and named in the target as `boundary = "<name>"`. A 0.2 config has no boundaries, so 0.3.0 refuses it with FG2047 and says what to add. `fastgate init` writes boundaries from the project's layout, and `fastgate help config-files` shows the shape.
- A reads table (`.fastgate/reads.toml`) adds inputs to a target and no longer narrows its pass inside its boundary. In 0.2 an edit to a file that no test imports kept the pass of a Python or web target with a table; now an edit to any code file in the boundary runs its tests again. Split the boundary to keep such edits apart.

What boundaries give you:

- An edit runs the tests of the boundaries that hold the changed path, and of the boundaries that use them. An edit outside every boundary, or to a README or other docs inside one, runs nothing and keeps the stored passes.
- `fastgate run <boundary or target>…` runs those, and `fastgate run --all` runs every test target.
- A file Git tracks counts wherever it lies, also under a name such as `vendor/` or `build/` that fastgate leaves out when Git does not track the file. Only documentation is left out. `docs = "include"` under `[boundaries]`, or in one boundary, counts it too.
- A boundary with long lists can keep them in a file of its own, `.fastgate/boundaries/<name>/settings`, and `fastgate.toml` says which keys live there.
- A link to a folder counts by the files behind it, so an edit behind a link in a boundary runs its tests again.

How a pass is checked:

- A pass rests on two looks at the files a target counts, one before its run and one after. A counted file that changed in between stores no pass, and the message names the file.
- On Linux, while a test runs fresh, fastgate also watches the files Git ignores that the target does not already count. One that a test opened and that did not change counts by its content from then on, and FG2048 names it with the line that declares it. One that a test read and that changed during the run stores no pass, and FG6038 names it. A file a test only writes costs nothing.
- A tracked doc that a test reads and that no config line names is not counted. `fastgate check --reads <target>` runs the target once under a watch of the whole checkout, stores nothing, and prints every file the tests opened that the pass does not count, with the `include` or `reads` line that counts it and the file that line belongs in.
- A pass remembers the ignored files it counts, so `fastgate run --changed <ref>` runs a target after an edit to one of them, although Git shows no such edit.
- A file a test writes again with the same bytes keeps its pass once the target's `rewrites` names it, by its path or by a glob. One message names every such file and prints the line to commit. The line names up to 8 files each by its path, and folds a folder into `<folder>/*` only where Git lists no other file in it.
- A file that a run creates and that the target's `rewrites` names stands as the run left it, so the next run reuses the pass. It stays counted by its content: an edit to it runs the tests again.
- When a fresh run leaves behind other ignored files or empty folders that its pass counts, FG6042 names them: the pass holds the files as they were before the run, so the next run counts them and runs once more. `[cache] exclude` settles it where no test reads them, and `rewrites` where the target writes them.
- An empty folder under a tool's cache name, such as the `.benchmarks` that pytest-benchmark makes, counts for nothing.
- `fastgate explain <code>` ends with the page of the fastgate skill that walks through the fix.
- On Windows, a checkout that turns line endings into CRLF reuses passes as an LF checkout does.

Known limits of 0.3.0:

- A link to a folder that lies inside a folder the key leaves out by name, such as `data/dist/link`, and that leads outside the checkout or to an ignored folder, counts only by its own text. An edit behind it keeps the pass, and no warning names it yet.
- A test's programs are not compared before and after the tests. Another build that makes a test's program again in a shared build folder while the tests run is not noticed. The same holds in 0.2.
- A new ignored file that matches a `reads` or `include` glob is seen by a full run and by the target's next lookup, not by `--changed`.
- An ignored file that no config names, edited with its size and write time kept, can still be answered by Go's own saved results. The same holds in 0.2.
- The run after one that left counted ignored files behind says `changed: ["ignored files"]` and names no file. FG6042 on the run before names them.
- Two builds of the same version share their stored passes. A binary built or patched locally can so answer from a pass that another build of that version stored. Give such a build its own `FASTGATE_HOME`.
- The four tests that run the real .NET SDK have not run: they need packages from NuGet, and the test harness gives a test no network. The .NET runner is tested against a stand-in for `dotnet` only.
- On macOS and Windows nothing watches the files a test opens, so the committed config stands alone there. FG2052 says so once per project.

Also:

- `--config` or `FASTGATE_CONFIG` through a linked folder works for Rust targets. Before, every such run stopped with "could not verify Rust config". The project root is now the resolved folder, whatever path named the config.
- `fastgate init` never writes `.fastgate/**` into a boundary's `paths`, also when the project's `.fastgate/` folder is there before it runs.
- A changed ignored file is read once, not again on every run, and two targets with different boundaries no longer make each other read their ignored files again.
- A test that runs out of memory no longer takes fastgate's cleanup with it: the kernel now picks the test's processes before fastgate's own launcher.

## 0.2.1

The first public release.

- Runs Rust, Go, pytest, Vitest, Jest, Bun, CTest and `dotnet test` targets, and any other command.
- An unchanged target answers from its last pass, also in another worktree. After an edit, Rust and Go run only what the edit can reach.
- `fastgate init` writes the config from the project.
- One queue shares the cores and memory between every run on the machine.
- `fastgate gate` runs lint, type checks and tests in one go.
- Files for Linux, macOS and Windows on x86_64 and arm64, and `install.sh`.
- An agent skill, as a Claude Code plugin and for other agents.
