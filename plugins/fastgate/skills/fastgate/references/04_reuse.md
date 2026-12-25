# When a pass is reused, and when a target runs again

fastgate can reuse a successful test when the declared inputs, build facts and settings still match. A complete declaration matters because a missing input can hide a change. The output then says `reused from the last pass, nothing ran`. This is on by default and needs no setting.

## Contents

- A target runs every time?
- What is reused
- A run with `--filter` or `--case`
- What counts as a change
- The reads table (`.fastgate/reads.toml`)
- Targets that always run
- Named test resources
- Containers
- Lint, format and typecheck units
- A gate with nothing else to run
- What fastgate does not see
- How fastgate checks itself
- Runs over a change: Rust and Go packages
- Declared inputs (`cache-inputs = "declared"`)
- Cargo's blind spots
- What the worktrees of one repository share
- Cleaning up

## A target runs every time?

1. Run `fastgate why <target>`. Its `cache:` line names the cause, most often a file that the run itself writes.
2. Apply the fix for that message:

   | The `cache:` line says | Do this |
   |---|---|
   | commit `x` before relying on its boundaries, or on its ignore rules | Review the file named in the message, then commit it. The pass that this run stored answers after that commit. Its bytes must match the committed version at `HEAD` or the result of Git’s checkout conversion. When a target ran though a stored pass matches, the plain output of the run says so too, in one line at its end |
   | `x` appeared after the steps it needs had run, and a step that names no `inputs` may have looked for it | Another target of the run made `x`. Name what each step reads in its `inputs`, and add `x` to `.fastignore` if no test reads it. See `02_config.md` § Where a step's files go |
   | `x` changed after the steps it needs had run | The same (FG6046). If a step makes `x`, let no other target write it |
   | the ignored `x` (and N more files) was read and changed during the command (FG6038) | If this target alone writes them during its run, commit the `rewrites` line the warning prints: it names every such file of the run, and the files put back too. If the message says that `x` was last written before the target started, name it in the `outputs` of the step that writes it instead. If `x` is a cache, add the suggested path to `.fastignore`. See § What counts as a change |
   | the ignored `x` that a test opened changed while fastgate recorded it | Keep other programs away from `x` while the tests run |
   | `x` appeared during the command, or changed during the command | Write `x` to a temporary folder. Or, if no test reads `x`, add it to `.gitignore` and to `.fastignore` |
   | the ignored `x` changed during the command | Add the suggested path to `.fastignore`, if no test reads it |
   | the `ignored files` changed, right after a run that warned FG6042 | That run left files that no line says it writes, and it names the visible ones. Add the suggested path to `.fastignore` if no test reads them, or declare them in `rewrites` if the target writes them. Otherwise the run after this one reuses |
   | the `ignored files that a step may read` changed | An ignored file is not what it was right after the target's step ran, and the step names no `inputs`, so it may read that file. Name what the step reads in its `inputs`, or add the file to `.fastignore` if nothing reads it |
   | `x` (and N more files) were written during the command and hold what they held before | If this target alone writes them during its run, commit the `rewrites` line the message prints in its table: it names every such file of the run, each by its path while there are at most 8, and past that a folder by `<folder>/*` only where Git lists no other file in it (§ Files a run writes). Otherwise keep other programs away from them while the tests run |
   | the target always runs, because `docker` has a state that no file shows | Name the images in `container-images`, if § Containers allows it |
   | the images in `container-images` are not all known | The message ends with the command that failed. Start Docker, or pull the image. A first run that pulls it stores no pass, the next one does. Until then the target runs every time, and other targets that need the same steps go on |
   | the target always runs, because `ssh` or `kubectl` has a state that no file shows | Leave it. fastgate cannot see that state, so it runs the target each time |
   | the target sets `cache-inputs = "never"` | Remove the key, if files alone decide the result. A whole gate can still answer for it, § A gate with nothing else to run |
   | no earlier run of it is recorded in this checkout, and the last run in `x` differs in … | Nothing to fix for a first run whose files differ. When only `PATH` or another variable differs, start both worktrees from the same shell setup, and the next new worktree reuses the passes. A usual cause is a `PATH` entry that names one checkout by its full path |
   | the project driver selects its own test inputs | Leave it. A `launcher` that ends in `{args}` picks its own files, so the target runs each time |

3. Repeat the same run to check eligibility. Inspect `fastgate why <target>` if the second run still launches the target. A fresh run can be required.

When ignored inputs differ from a verified pass, `fastgate why <target>` shows up to eight added or changed paths and the run that supplied the pass. Use `fastgate why <target> --run <id>` for the comparison saved at that lookup. In JSON, `cache.changed_ignored.origin` identifies the pass. The separate `changed` list compares with the previous decision, which could have failed. The reason names these parts too, as in `there is no matching verified pass (changed: files, toolchain)`. A checkout with no earlier run on record compares with the last run in another worktree of the repository, which `cache.compared_with` names. A change can be a file stamp. The comparison cannot say who wrote a file.

Fastgate takes every displayed name from the checkout at lookup time. It counts removed paths without naming them. It also counts names hidden by the current redactor. In JSON these counts are `removed` and `protected` under `cache.changed_ignored`. A partial comparison gives lower bounds. A saved report keeps the names that were visible at that lookup.

Warnings and saved reasons omit protected names and any config examples that would repeat them. In JSON, `cache.protected_unwatched` counts hidden entries in the unwatched list. The read audit reports withheld entries in `reads.protected` and suggests config lines only for visible files.

The evidence has a 1 MiB limit per checkout and target. Large maps keep both ends in path order. A partial result can omit paths because of that limit, the display limit, protected names or missing evidence. Older runs may have no path detail. On Linux, `fastgate cache status` counts this evidence as traces and `fastgate cache prune --apply` applies the trace budget. Removing evidence leaves the pass valid. A cache hit does not rebuild the evidence. A busy writer skips the trace and leaves the verdict intact.

Never exclude a file that a test reads, because fastgate would then reuse a pass after that file changed.

Look at the other targets too. A target that writes into a shared folder makes every target that reads the folder run again, so fix the writer.

## What is reused

| Check | Reused |
|---|---|
| a whole test target of any runner, and each part of a `parts` target | when the declarations and input checks allow it |
| the packages of a Rust target that an edit reaches | yes, for those packages alone |
| a single test file or test case inside a target that runs | no, every test of a target that runs runs |
| a `tsc`, `mypy` or `ty` unit | yes |
| `bun-check`, including a `tsc` unit checked with Bun | yes. The gate reuses only another gate pass (`02_config.md` § TypeScript: bun check or tsc) |
| a native Clippy or rustfmt unit | yes (§ Lint, format and typecheck units) |
| a native `ruff`, `oxlint` or `oxfmt` unit | yes, until any file that counts changes (§ Lint, format and typecheck units) |
| a command unit, a `runner = "command"` target with a `rung` | yes, as a test target does (`02_config.md` § Lint, format and typecheck units) |
| a run with `--filter` or `--case` | yes, from a pass of the whole target or from an earlier green run of the same filter (§ A run with `--filter` or `--case`) |

| To turn reuse off for | Use |
|---|---|
| one run | `--no-cache`, which also saves no pass for the next run |
| one target or unit | `cache-inputs = "never"`. A gate can still answer for a target (§ A gate with nothing else to run) |
| the whole project | `[cache] reuse = false`, which `--cache` does not override |
| the packages of a Rust target, but not whole targets | `[cache] reuse = "whole"` |

- A pass with a retried case is never stored.
- On Linux, a target in which the kernel recorded an out-of-memory event stores no pass, even when no process was killed. `cache.why` says so.
- fastgate looks for a pass before it starts the steps in `needs`, so a reused target starts no step.
- A run whose targets are all reused takes no share of the machine. It ends at once, also on a full machine, and reports `width` 0.

## A run with `--filter` or `--case`

Such a run looks for a pass as every run does, by the same files, settings and tools. Two kinds of pass answer it:

| The pass is of | It answers |
|---|---|
| the whole target | each filter that takes at least one of its cases, with those cases counted |
| an earlier green run of the same filter | that filter alone, whatever the order of its texts. It never answers for the whole target or for another filter, not even for one that takes fewer cases |

```text
$ fastgate run t --filter beta
fastgate run: green · 1 target · 1 case · reused from the last pass, nothing ran, `--no-cache` runs fresh
```

- `cache.why` says which of the two it was: `a verified pass of the whole target, which covers the chosen cases`, or `a verified pass of the chosen cases alone, not of the whole target`. `reused.origin` names the run that earned it, and `reused.says` has the words of the line above.
- **A reused answer proves nothing about a flaky test, because no test ran.** Add `--no-cache` each time you look for one (`07_flaky-and-slow.md` § A case that passes only sometimes).
- A red case ends every pass over the same files: that of the whole target and that of every filter, also of one that does not take the case. A run of some cases that you stop, that runs over its cap or that leaves a process behind stores nothing.
- A filter that takes no case of the target runs, and says so with exit 2. Over several targets, each target that has no such case starts to find that out.
- `[cache] reuse = "whole"` keeps no pass of a filter. A pass of the whole target still answers one.

The runner's own rule for filters says which cases of the stored pass a filter takes. Where the stored names cannot tell, the pass of the whole target does not answer, and only an earlier run of the same filter does:

| Runner | The whole target does not answer when |
|---|---|
| `rust` | the target sets its own `filter`, because the one on the command line replaces it; or the filter takes a doctest and is `--case` or holds a space, which rustdoc cannot take |
| `pytest` | the filter takes a case by what stands in its `[…]`, because a test can make those names while pytest collects. A target with a database for each worker takes no filter at all (FG6024) |
| `dotnet` | the filter takes a case by the arguments in its `(…)` |
| `vitest`, `jest`, `bun` | the filter takes a case that the whole run skipped, because a name pattern in the project's config can have left it out; or it takes the case only by its file, its project or the `#2` of a second case of one name, which these tools do not look at |
| `go`, `cmake`, `command` | never. A filter on `go` reads the top-level test, so a subtest is no case of its own, and a `command` without `per-file` runs whole or not at all |

A pass from a fastgate before 0.7.1 does not hold the names of its cases, so it answers no filter.

## What counts as a change

### The project's promise

For a test target, start with its boundary's paths and each boundary it uses, transitively. Apply each boundary's filters as described in `02_config.md` § Boundaries, filters and warnings. Add the target's explicit `reads`, the runner's build inputs, programs, settings and dependencies. An ordinary edit outside this set leaves the target's pass intact. A shared input can invalidate several targets.

If a script only copies a file whose name also names a program, you can declare the exact filename under `[cache.data-names]` in `fastgate.toml`.

```toml
[cache.data-names]
"scripts/copy.ts" = ["build"]
```

This is a promise about every occurrence of that bare name in that script. Check that the name never supplies a computed command. A mistaken promise can reuse a stale pass. The file remains an input, even when it is missing, binary or too large to parse. Fastgate counts the name in the starting working directory and beside the script. It also counts it under literal `cd` destinations and child `cwd` values it resolves. When a script changes directory, list the actual project-relative path in the target's `reads`, for example `reads = ["fixtures/schema.json"]`. A computed path can escape the directories fastgate resolves.

A parsed launch still counts and another script gets no exemption. A parent can run a diagnostic that a child writes. A catch handler can execute the message of a thrown error. Verify the caller before declaring a name in either one. Use exact project-relative script paths and bare names. The scanner applies declarations to parsed shell and JavaScript or TypeScript scripts. After a run, `fastgate why TARGET` names the declaration it used. `fastgate check` warns with FG4025 when a file or word disappears.

Review the paths against the code, test fixtures and build scripts. For reuse, Git must have the exact project file and relevant configuration fragments at `HEAD`. Git checkout conversions such as CRLF are accepted. This includes files that define boundaries, root filters, output exclusions, the target's assignment or its reads. While one of these files differs from `HEAD`, every target whose boundaries it helps to declare runs fresh. Such a run stores its pass, and the commit of exactly those files makes it count: gate, commit, and the next gate reuses. A target with `needs` is the exception: it stores no pass until the files are committed, because its steps could write a file that only the draft counts. An edit that you take back finds the passes from before it. Commit the reviewed files through the project's usual workflow.

A pass rests on two looks at the files the target counts, one before its run and one after. On Linux, while a boundary's test runs fresh, fastgate also watches the files that nobody named: files that Git ignores, that were there when the target started, that its key leaves out, and that no role claims. An input of the key, an `include`, a `rewrites` file, a file a build tool named, a tool's cache, a build's output folder and fastgate's own state are not watched. The kernel names no reader, so what the watch sees does only this:

- A file opened and unchanged since before the target started gets a content stamp in the pass, so a later edit starts the target again. FG2048 names the first such file if visible and counts the others. Use a `!` rule in `.fastignore` if tests need the file. Exclude it only if no check depends on it. A file fastgate never reads, such as a `.env`, gets no stamp. The warning counts these files. Up to 5,000 files and 256 MiB count. The warning names how many more were left out.
- A file a test read that changed, vanished or was replaced during the run keeps this run's pass from being stored, even when its bytes end as they started, because another program can write it and put it back while a test reads it. One FG6038 names every such file of the run in one `rewrites` line, for files the target alone writes, together with the files the run put back. For a single file it also gives the `.fastignore` line, for a cache. The run's own result stands, earlier passes stay, and nothing waits or retries.
- A file only written, or new during the run, costs nothing. A test can make, read and remove scratch files, and rewrite a report it never reads.
- What could not be watched, such as a folder the account cannot read, more than 4,096 folders, more than 1,000 subfolders in the `outputs` of a target's steps or lost events, gives one FG2051 warning per run and never keeps the target's pass from being stored. A CMake test then keeps no pass of its own (§ A CMake test program).

No file Git lists is watched, docs in a lane included: any program on the machine, such as an agent's search, may read one while a test runs. A test that reads a listed file outside its lane and not given to it by a `[[rule]]`, or a default-ignored listed file such as a doc, must name it in `paths`, `include` or `reads`; until then an edit to it reuses the pass. `fastgate check --reads <target>` runs the target once under a watch of the whole checkout and prints the line for each such file (`02_config.md` § `fastgate check`). Observation only adds checks. It never removes a declared input or selects a target for `--changed`. A hit starts no test and watches nothing. Metadata checks and attempts to open missing files go unseen. A command that selects tests from a cache, such as `pytest --lf` or `pytest --ff`, cannot provide a reusable pass.

A pass is independent of the machine grant. If a test depends on granted resources, pin them in the project or disable reuse for that target.

On macOS and Windows, fastgate relies on the committed declarations without watching file opens. FG2052 appears on the first reuse per checkout, in `check` and in `why` for a cached target. A missing declaration can cause a stale pass. Set `warnings.runtime-watch = false` to suppress this notice.

### What a `command` target counts

A `command` target counts the files that its config names: in its boundary and `uses`, in `include` and `reads`, in the inputs of its steps, and the scripts that its words start. It does not learn what a compiler or a script finds by itself, such as a header that a source file includes. After an edit to such a file, the old pass still answers.

- For C and C++, use `runner = "cmake"` (`02_config.md` § Targets). It counts every header that the compiler read. A `command` target that calls `ctest`, itself or in a step, gets the warning FG2064 in `fastgate check` and in each run that keeps or uses its pass.
- For another tool, run `fastgate check --reads <target>` and add the lines it prints. It names only what that one run opened. In a project that is already built the compiler does not start, so no header is named. Remove what the command built first.
- When nobody can name the files, set `cache-inputs = "never"`. The target then runs every time.

### Files a run writes

A file that changes during a run stores no pass, even when it ends with the bytes it started with, because another program can write it and put it back while a test reads it. Repetition proves nothing: that looks the same on every run. When the target itself writes a file again on each run, such as a test of a file watcher that edits a fixture and puts it back, say so in the committed config:

```toml
# in the file of the boundary it tests
[target.watcher]
runner = "command"
command = ["sh", "test.sh"]
rewrites = ["data/input.txt"]
```

- Each entry is a file or a glob of files, relative to the project root, such as `packages/*/types/**` for the files a test generates again: no `!` entry, no absolute path, no `.` or `..`. Set on a boundary, it holds for every target of that boundary; a target's own `rewrites` replaces its boundary's.
- A refusal for files put back names them all in one `rewrites` line. Up to 8 files are each named by their path. Past that, the files of a folder become `<folder>/*` only where Git lists no other file in that folder, so the line never declares a file the run did not write again; the line names up to 64 entries and counts the rest. A wider glob, such as `<folder>/**`, is offered too when Git lists nothing else below that folder, as for a folder of generated files that Git ignores. Any glob you choose is accepted, but every file it matches is then declared.
- It promises that this target is the only writer of the file during its run, and that it writes the file from its keyed inputs. Only add it then.
- The file is an input, counted by its content at the start, whether Git tracks it, ignores it, or the default filters skip it. An edit to it selects the target and changes the key.
- After a fresh run, the file may have been written if its kind, mode and bytes at the end equal those at the start. Other bytes at the end store no pass, and the next run starts from them. A reuse still needs the file unchanged between its two looks.
- It must be committed, like the boundaries and `reads`, and it is part of the key.
- A file that the run creates, such as data a test builds when it is missing and reads on later runs, stands as the run left it. When every counted file that appeared during a fresh run is one that `rewrites` or a step declares, the pass is also stored under the key of the files as the run left them, so the next run reuses it, and the run warns of nothing. A new file that matches a declared read prevents storing the pass. Any other file that appeared, the run's own or another program's, is new to the key. The pass holds the files as they were before, so the next run counts it and starts the target again. FG6042 lists visible new files and counts protected ones on the run that made them. Add the suggested path to `.fastignore` if no test reads those files, or declare them in `rewrites` if the target writes them.
- For a `command` target, every program in Cargo's build folder counts, such as `target/debug/app`, because a test may start it. So a target like `command = ["cargo", "test", "-p", "lib"]` runs again after each edit that makes Cargo build any program of the workspace anew, and the target that builds it needs two runs (`FG6038`). When a program changes after such a target reused its pass, the run can end with exit 3 (`FG6036`). If no test of these targets starts a program from there, add `/target/` to `.fastignore`. `runner = "rust"` counts none of these programs.

In a gate, the same line decides more than the pass. A test that writes other bytes into a file that Git tracks, and that the test or another part of the gate reads, ends the gate with exit 3 (FG9013), because its parts then checked two states of the checkout. If the target that reads the file writes it itself, name it in that target's `rewrites`. If a step of that target writes it, name it in the step's `outputs`. Otherwise let the test write into a temporary folder. Neither line helps when a unit with a built-in lint, format or typecheck tool reads the file too, because that tool checked the older bytes. Then run the program that writes the file before the gate and commit what it wrote: a file that is written again with the same bytes does not end the gate. A new file that Git does not track, such as a report, needs no line unless it is source code that a part reads, or a `reads` spells out its path. An ignored file whose path a `reads` spells out counts here like a tracked one. For it, the `rewrites` of any target of the gate that writes it counts. One that only a glob or a folder in `reads` takes in does not count. fastgate opens no `.env` file, so during the tests it notices an edit there only when the file's length changes.

Choose the fix that describes the dependency. A shared fixture belongs in a boundary's `paths`. For a default-ignored input inside those paths, use `include`. For a single consumer, use `reads` even outside the boundary. Disabling `warnings.ignored-read` hides the diagnostic. The same inputs and checks still apply.

```toml
# .fastgate/boundaries/billing.toml
paths = ["billing/**"]
include = ["billing/docs/tax-example.md"]

[target.invoices]
runner = "pytest"
cwd = "billing"
reads = ["fixtures/vat.csv"]
```

### File inputs

Tracked and new untracked files in scope count by content unless Git ignores them or a more specific check applies.

One file does not count: the file that this command's own output goes to, as in `fastgate run > out.txt`. That holds only when Git does not track the file and it is empty when the run starts. A file that already holds text and that `>>` adds to counts. The file of `| tee out.txt` counts too, because fastgate cannot see who writes it. Put such files outside the project or in `.gitignore`.

**Files Git ignores inside the scope.** Boundary filters still apply. For real inputs in Git-ignored folders, declare the paths explicitly. When a command creates a new Git-ignored file or an empty folder, fastgate can store the pass under the inputs it found at the start. A checkout where that path already exists gets a different key if it counts for the target. So the next run starts the target again, unless `rewrites` declares the file (§ Files a run writes). An empty folder named like a tool's cache, such as `.benchmarks` or `.pytest_cache`, counts for nothing, because Git can neither track nor ignore an empty folder. A cache folder with files, such as Python's `__pycache__`, counts only where a glob spells its path, as `app/__pycache__/**` does. A wildcard such as `app/**` leaves it out, so bytecode an interpreter writes while other consumers of the steps wait stops none of them. Python loads that bytecode only beside its source, which the read still counts. A concurrent writer can look like the command itself. Keep unrelated writers away from test inputs.

- A folder of up to 5,000 files and 256 MiB counts by content. In a larger folder, programs, loadable libraries and file links still count by content, including the bytes behind a link. A matching stable file stamp saves reading those bytes again. Other files in the folder count by path, size and time.
- A link whose destination fastgate cannot verify can prevent reuse. Build outputs needed for tests still count through the build facts.
- `fastgate plan` picks a target for an ignored file its pass counted (`ignored-moved`) only when the file may hold other bytes. An install in another worktree that links the same stored file, as bun, pnpm and uv do, moves only its change time: the plan then reads that one file and leaves the target out when its content is the recorded one. `fastgate run --changed` and `fastgate gate` read every such moved file once, leave its target out when the content is the recorded one, and keep the new stamp, so later plans read it no more. `fastgate plan` and `fastgate why` only read.
- `--changed` answers for the files in the checkout, ignored ones too, and compares the ignored ones with the target's last pass in this checkout, also when that pass was of another environment. A package installed, updated or removed in a Python environment or in `node_modules`, and generated code that appears there, selects its targets too. A new compiler or another environment variable selects no target there. Every pass key counts those, so a `fastgate run` without `--changed` sees them.
- `--changed` can miss two changes behind a link that Git tracks: a new file in an ignored folder that the link leads to, and an edit of an ignored file that it leads to, when fastgate did not see the test read that file. A `fastgate run` without `--changed` finds both. To have `--changed` find them, name the folder or the file that the link leads to in `reads`.
- If a test needs a folder to exist, have its setup create that folder. An ignored output directory may be missing in another worktree.
- For a Rust or Go target, check ignored inputs outside the package folders, such as `web/dist` served by a Rust server. Name them in the target’s `reads` and check the Git-ignore policy with `fastgate why <target>`.

**Outputs that no check needs.** Put a narrow rule in a committed `.fastignore` at the project root or in the affected folder. The same rule applies to selection, pass keys, file walks and scans for edits during lint and typecheck. It can hide tracked data and also keeps the read audit from looking there, but for the programs in Cargo's build folder that a test starts. Check the code and fixtures before excluding a folder.

```gitignore
# .fastignore at the project root
/pgdata/
/logs/
```

Here `/logs/` leaves `bench-data/logs/expected.json` available. Bare `logs` would hide it. To skip output inside only one application, put `/logs/` in that application’s `.fastignore`. A `!` rule can restore a required input if its parents are open. See `02_config.md` § Paths every boundary leaves out. Name inputs a single target requires in its `reads`, with the folder: `logs/**` takes the folder back for that target, and `**` does not.

**Installed packages.** `node_modules`, `vendor` and a Python environment count by the package manager's own record of them. If a test also reads generated data there, name the input explicitly. A Python package of the checkout that is installed as editable counts by the files in the folder that the install leads to, for each target whose boundary holds the folder of a `pyproject.toml` that names the package, such as `apps/a/**`, and so on through the `pyproject.toml` of that package. In every other case add the package's boundary to `uses`: when the boundary lists folders beside the file, such as `["src/**", "pyproject.toml"]`, or when no such file names the package. With `uses`, `--changed` also sees the edit in a new worktree before the target has run there.

**Programs and settings.**

- the target’s settings and effective environment, including any thread count set by the project. A scheduling grant alone leaves the key unchanged.
- for each step that runs before the target, its own or one of the `parts` target above it, the value it inherits for each variable that the target's own `env` sets and the step's own `env` does not. The target's value hides the inherited one from the target, but the step still reads it, so a change to it alone runs the target and its step again. A step that sets the variable in its own `env` keeps the pass;
- for a step that starts in another context than its target, what the step finds in its own: the programs on its own search path, the modules a variable adds, the settings in its own home and the container images in the engine it reaches. A step starts in another context when its environment differs from its target's, such as when the target sets its own `PATH`, `NODE_PATH`, `HOME` or `DOCKER_HOST`, or when the target sets `cwd` and the step runs at the project root, because a version manager can choose by folder and a relative path such as `PYTHONPATH = '../ext'` then names another folder. A script that two steps run in two contexts counts in each. A module folder outside the checkout that only the step's context names makes the target run each time, as one in the target's own does;
- the programs that the command, its `wrap` and its steps start by their first word. Behind a version manager such as mise, pyenv or rustup, the version it picks counts. For mise, its own program counts too, because fastgate looks for a program in the folders that `mise bin-paths` lists. After a fresh run it asks `mise which` for each program, and stores no pass when one answer is another; `cache.why` names it. It asks once: the answer counts for later runs while mise's program, its folders, its tools (`mise ls --current`), its variables and the folder of the target stay the same, for a month at most. Each tool that mise uses in the folder counts by its version, also one that the target does not name, because mise sets variables by it, such as `JAVA_HOME`. So after an update of any of them each target that can start a tool through the shims runs once more;
- the variables that mise sets for a program behind its shims, wherever they come from: `[env]` in `mise.toml` or `mise.local.toml`, in a config file above the checkout or in the user's own, and a file that `_.file` names, such as a `.env`. fastgate reads only mise's config files, and opens no file with variables. When one of the config files lets mise set variables, or names `rust`, whose version only a variable tells, it asks `mise env --json` once for each folder and environment and keeps only one keyed digest of the answer. A variable that mise gives another value at each start, such as one with the time in it, counts by its name alone. The variables of the target's own `env` do not hide an edit there, because mise's `[env]` wins over them; only a `{ default = … }` there yields to them, and then an edit of it changes nothing. When mise does not answer, the target keeps no pass and `FG4026` says so. A mise older than 2024.10.8 cannot list its config files (`mise config ls --json`), so it is asked for its variables in every project, and its `PATH` with the folder of each tool counts;
- where a `[wrappers]` table of mise puts another program in place of one of these commands, every config file that mise reads there, also one above the checkout and the user's own. fastgate does not follow what the wrapper's program does, and each run says so (`FG4027`);
- each variable that a `wrap` sets, changes or takes away, for a target and for a step. fastgate starts itself once under the `wrap` to see them, and looks for every program and setting where they lead. So another compiler, search path or flag from the version manager's own config runs the target again. The values go only into one hash together: no report, log or message holds one. A value that is another one at each start, such as a new temporary folder, counts by its name only, so a pass does not notice a change to such a value. The umask that a `wrap` sets and the arguments that it adds or changes count too. A `wrap` that decides by the name of the program it starts cannot be seen this way, so let it treat every program alike. A `wrap` that leads to another folder, a container or another machine, or that starts as another user or group or apart from the network, keeps no pass, because fastgate cannot see what the programs see there, and FG4026 says what to do. So does a `wrap` that gives fastgate no answer. A run waits for one at most 60 seconds, and only once, unless a command of the project ran since, such as a step or an earlier rung of the gate;
- the version of the runner's own tool, such as `cargo`, `rustc`, `bun`, `node` or `go`. fastgate asks the tool with the variables that the runner starts it with, also those that the target's `wrap` sets, so the version that ran is the one that counts. On a new machine where a version manager has yet to install the tool, `fastgate run` and `gate` start it once before the tests, so it is installed, and the first run already stores its pass. One run at a time on the machine does so, each start may take as long as the target's `timeout` and at most 10 minutes, and the run says what it waits for. `plan`, `why` and `check` install nothing. A Rust toolchain is never installed: the run ends with exit 3 and names it. When a tool gives no answer, the tests still run, also behind a step that several targets share, no pass that depends on it is stored, and FG4026 names the tool once with what it said. A run waits for a tool as long as for a `wrap`, and as seldom;
- a script that the command names, as in `sh build/test.sh`, also in a folder that Git ignores. In an ignored folder only the words of the command itself count, not what a script or a `sh -c` line starts, and a file that a step writes counts by the step's `inputs`. Name any other such script in `reads`, and also this one when a step of the target lists no `outputs`;
- for a command, also each common tool on `PATH`: shells, Git, compilers, `make`, `cmake`, `ninja`, `node`, `npm`, `pnpm`, `yarn`, `bun`, `deno`, `tsc`, `python`, `uv`, `go`, `cargo`, `rustc`, `java`, `mvn`, `dotnet`, `swift`, `ruby`, `perl`, `php`, `just` and `mise`;
- the state of Git, when a script of the command, a step or a wrapper mentions `git`. Such a target runs again after each commit;
- the settings in the home of `git`, `go`, `cargo`, `npm`, `pnpm`, `yarn` and `bun`, when the command mentions the program. They count by size and time, and fastgate never opens them;
- for Go, each file that its packages are built from, and the version of each other module;
- for pytest, its settings file and the `conftest.py` files above the checkout, when the checkout has no settings of its own;
- for CMake, each file that a compiler, CMake itself or the project's `file()` calls read, also outside the checkout.

**To leave something out**

| What | Write |
|---|---|
| files a single suite leaves out | narrow `ignore` globs in that boundary’s file |
| a report at the project root that no check reads | `/report.xml` in the root `.fastignore` |
| an unread database volume that changes during lint or typecheck | `/pgdata/` in the root `.fastignore` if that is the volume’s path |

fastgate never opens a `.env` file. A tracked, unchanged one counts by Git’s content ID. Otherwise its path, size and time can affect reuse across worktrees. Exclude one only if no check depends on it.

## The reads table (`.fastgate/reads.toml`)

A reads table is optional. It describes additional file inputs and existence checks for individual runners. Keep the project boundaries complete and use target `reads` for files that should select that target on a change. A reads table does not replace a boundary or tell `--changed` which targets to run. Review and commit it with the project.

### Rust targets

For an eligible Rust target using `cache-inputs = "auto"`, account for these inputs when reviewing the `[rust]` section.

- a file of a package that the target tests, or of a local package they depend on, inside the workspace or outside it, or brought in by `[patch]`;
- a file that the compiler read for a program of the target, such as one that `include_str!` names in code, or that a build script names with `rerun-if-changed`;
- a file that the table or the target's own `reads` names;
- a Git-ignored input named in `reads` or restored by a `!` line in `.fastignore`,
- Cargo's files: the workspace's `Cargo.toml` and `Cargo.lock`, its `.cargo/config.toml` files, the toolchain file, and the table itself. The names of the variables that the `[env]` table of those files gives the tests count too.

```toml
# .fastgate/reads.toml
[rust]
"mdtest" = ["crates/linter/resources/**"]
"cli --test integration" = { reads = ["docs/**"], looks = [".git", "pyproject.toml"] }
"*" = { looks = [".insta.yaml"] }
```

- One entry for each program: `"*"` for every program, a package as `"api"`, or one of its programs as `"api --lib"`, `"api --test fixtures"`, `"api --bin tool"`, `"api --bench speed"` or `"api --example demo"`.
- `reads` are globs, relative to the project's folder. A file they match counts by content. A folder's name counts every file below it.
- `looks` are paths where only whether something is there counts, and what kind of thing: a config file that the tests look for, or `.git`.
- The table adds inputs. No section can remove a file from the target’s boundary. A bare `"**"` adds no extra paths. If inputs cannot be bounded, use `cache-inputs = "never"`.
- Cargo reads the workspace manifests even for a single package. For build scripts, proc macros and local packages, include any other inputs that the compiler cannot report.
- For doctests, fastgate parses the Markdown blocks rustdoc compiles. It counts files named by `include!`, `include_str!` and `include_bytes!` by content, including ignored files. This covers literal paths relative to the source or anchored at `CARGO_MANIFEST_DIR`. Build inputs stand for files generated under `OUT_DIR`.
- When fastgate cannot resolve a block, FG4022 names the file and line once per checkout. That warning alone permits reuse. On Linux an observed open by rustdoc adds a stable ignored input to the pass or prevents storage for an undeclared cross-boundary read. Add the path to `reads` or use `include` for an ignored input. A computed path or alias that escapes observation can hide an input.
- A file link in scope counts by its text and destination contents. A folder link across boundaries can prevent reuse. So can a `looks` path through a link.
- Run `fastgate check` to see missing entries. A target with `cache-inputs = "declared"` uses its explicit input settings.

### Go targets

Review these additional inputs for Go targets using `cache-inputs = "auto"` and a `[go]` section.

- a file in the folder of a package that the target's tests are built from, or below that folder, in the person's own modules: the main module, each module of `go.work`, and a module that `replace` takes from a local folder;
- the `vendor` folder, when Go builds from it;
- a file that Go names for a package, such as an embedded file, also one that Git ignores;
- a file that Git ignores in the folder of a package, and in the whole module while a link to a folder lies in the folder of a package, because the link can lead anywhere there;
- each own module's `go.mod`, the `go.work` and `go.work.sum` that Go reads, and every `go.sum`;
- each file that the program of `CC` or `CXX` may be, by its path or by its name on Go's `PATH`, such as `./tools/cc`, while cgo is on: every one the `PATH` finds, with whether it is a program, because Go starts the first that is;
- the `go` program that the target's `PATH` finds, such as a script of the checkout that stands in for it;
- the profile that `-pgo` in `GOFLAGS` names, such as `-pgo=profiles/cpu.pprof`;
- a file that the table or the target's own `reads` names, also one that Git ignores;
- the table itself.

A module from the module cache counts by its version.

```toml
# .fastgate/reads.toml
[go]
"example.com/app/store" = ["testdata/**", "migrations/**"]
"*" = { looks = [".git"] }
```

- An entry names a package by its import path, as `go list` prints it, or `"*"` for every package. Name a test file's package, such as `store_test`, by the package it tests, `example.com/app/store`. A folder, such as `"store"`, names nothing: `fastgate check` says which import path the folder holds.
- A package can read files outside its source folder. Check subprocesses and fixture paths against the declared boundary.
- A test runs in its package's folder. A file it opens outside that folder, such as `../../testdata/golden.json`, needs a glob in the table. So does every file that a program the test starts reads, such as `go run ../cmd/tool` or `exec.Command("./scripts/seed.sh")`.
- A target whose tests are built from C, SWIG or unverified assembly code keeps no pass, and no entry changes that. Go's build cache does not see a header that such code includes from outside its package's folder, such as through `#cgo CFLAGS: -I${SRCDIR}/../include`, so after an edit to one Go can build with the old header, and neither Go nor a table can say when the build is fresh. That holds for a package of the person's own with cgo, SWIG or assembly (`.s`) files, for a released or vendored one, and for C code of Go's own, such as `os/user` or `runtime/cgo`, while a `CGO_*FLAGS` setting differs from Go's default, `CPATH`, `C_INCLUDE_PATH`, `CPLUS_INCLUDE_PATH` or `OBJC_INCLUDE_PATH` is set, or `CC` or `CXX` holds arguments, such as `cc -Iinclude` or `ccache gcc`, or names a program of the checkout. Go's own C code with Go's defaults keeps the pass.
- `GOFLAGS` with `-toolexec` or `-exec` starts a program that can read any file, and a flag such as `-gcflags`, `-ldflags`, `-asmflags` or `-coverpkg` can name files that no tool reports. The key holds the flags, but fastgate does not see what they read. When the boundary leaves such a file out, name it in the table or in the target's `reads`. With such a flag, a target built from an assembly-only dependency keeps no pass, and no entry changes that.
- A target keeps no pass while `GOFLAGS` asks Go to stamp the tests with the Git state, with `-buildvcs` or `-buildvcs=true`, because a commit or an edit anywhere changes what the tests see.
- An assembly-only dependency can qualify when Go reports an unreplaced module with the full checksum in go.sum and the package lives at its expected path in Go’s module cache. Fastgate counts its assembly sources and requires plain includes of Go’s built-in headers or the generated go_asm.h. An unknown directive, a shadow header or custom assembler flags prevent reuse.
- A target that builds C or unverified assembly code runs every time, but after an edit to a header outside the package's folder Go may still build with the old one, so a run that passes does not show that the new header builds. `--no-cache` compiles the person's own and released packages with C or assembly again, but not Go's own, such as `os/user` under a `CC` with `-I`.

### A CMake configure

CMake configures again when a file its configure read has changed. Its trace names the files that the project's own commands read, but not those a program read that the configure started in the checkout, such as `execute_process(COMMAND python3 scripts/generate.py)`. Such programs can require a fresh configure because the trace cannot prove their inputs. The `"(configure)"` entry of a `[cmake]` section says what those programs read:

```toml
# .fastgate/reads.toml
[cmake]
"(configure)" = { reads = ["scripts/**", "include/config.h"], looks = ["framework/.git"] }
```

- Only an edit to a file the `reads` globs name, or something coming or going at a `looks` path, then configures again, beside the files CMake's own commands read, which always count. Such a configure starts from an empty CMake cache, because the program may have set a cached value from what it read.
- The entry speaks for every configure of the project. Adding, changing or removing it configures again once, with an empty cache.
- A link inside the checkout where a `reads` glob reaches, to a file or to a folder, or a `looks` path through a link, prevents narrowing the configure inputs because a link can redirect a read.
- A `reads` glob may not name `.git`: fastgate never counts the files there, so `fastgate check` stops on it. Put `.git` or a path inside it in `looks` to count whether it is there.
- An absent entry, an unreadable table or `reads = ["**"]` provides no narrower promise for the configure step.

### A CMake test program

On Linux, a CTest test whose program the build made can keep its own pass, so after an edit only the tests whose programs changed run, and the target's pass rests on the kept ones. It needs an entry in the `[cmake]` section named like the program's file, or `"*"` for every program, because CTest does not say what a test reads beyond its command:

```toml
# .fastgate/reads.toml
[cmake]
"*" = []
test_suite_x509 = ["tests/data_files/**"]
```

- The test keeps its pass while each of these holds: the program's bytes; each library the system's loader finds for it, asked of the loader with `--list` in the test's working folder under its variables; everything in its working folder, by content, but for CMake's own files, the other tests' programs and what the build made and compiled; each file and folder that its command, the value after a flag's `=`, a part of an `ENVIRONMENT` value or `REQUIRED_FILES` names, inside the checkout or outside it, or that nothing is there; the inputs named by each entry for the test; its command and properties; CMake's version; the target's settings; what else the target's own pass rests on beside the files, such as the variables that its `wrap` sets. Paths count from the build folder and the checkout, also through the link a shared build reaches the checkout by, so worktrees share the passes.
- Of a source or header that the build made and a compiler read, such as a generated test suite, only the name counts in the working folder, because the programs compiled from it hold the rest. So after an edit to its template only their tests run. What no compiler read, such as a generated data file, counts by content for every test in the folder. When a test opens such a source itself, that run keeps no pass of a test, its log names the file, and from then on the file counts by content too.
- The entry is a promise for what none of these shows: a file the test opens outside its working folder by a name of its own, a program it starts, a library it loads by name with `dlopen`, and what those read. List those files in the entry. `fastgate check` names the programs whose command and variables named no file in the last run, because their passes rest on the entry alone.
- A test keeps a pass only from a first attempt that passed within its budget while its key held from before the run to after it, so a test that writes into another's working folder while that one runs keeps it from storing a pass. A run in which any test ran a second time stores none, because the files the first call left are removed before that attempt. When a test that passed keeps no pass because its key changed while it ran, the target's log says which parts changed and names the files of each working folder that came, went or changed, so the test that writes there can be found. A run that checks the target's own kept pass runs every test.
- Files that Git ignores and nothing names, such as your own `build/` in the checkout, are watched while the tests run. The run keeps the passes of its tests only when nothing opened such a file meanwhile and no new one came there, because a test that rests on its pass opens nothing for the watch to see. Otherwise FG2065 names the first such file, or what could not be watched. Often another program did it, such as an editor that indexes the checkout or a build of your own, and the next run can keep the passes. Name a file that a test reads in its entry here and in the target's `reads`. Add what no test reads to `.fastignore`, such as `/build/`, and nobody watches it. A pass also counts the names of these files and folders as Git lists them, not what lies in them, so each test runs once after a new one came beside them.
- Every other test runs as before, because fastgate cannot be sure of its key: one with no entry; one whose name another test shares; one whose library the loader finds by a path that is not whole, such as a relative `RPATH`; a named path that is not there and climbs with `..`; a named file that cannot be read, or a folder of more than 200,000 files; a fixture's setup, cleanup or user; one with `DEPENDS`, or that another test runs after; one whose program the loader does not start, such as a script, or that a link outside the build and the checkout holds, or that runs in a folder outside them; one with `ENVIRONMENT_MODIFICATION`; and every test on macOS and Windows.
- From 0.8.1, `fastgate why <target>` says why its tests ran: how many kept their pass, which parts of the other tests' keys changed since the last run in this checkout, and which files of their working folders came, went or changed. In a new worktree, or after a change of the CMake settings, it compares with the last run in another build folder. It also says why the run itself kept no pass. The target's log and `cache.programs` in `--json` hold the same lines. When one file of a working folder runs many tests that do not read it, give the tests a folder of their own with `WORKING_DIRECTORY`, or stop the build from putting that file there.
- In about one run in a hundred a kept pass runs again; one that no longer holds is dropped (FG6037). `--no-cache` runs every test.
- A test that fails, runs over its budget or passes only at a second try loses every pass it has, whichever way it ran: also under `--no-cache`, `--filter` or `--case`. So does a test without a result, because the target's time limit ended CTest or CTest crashed. A run that started it before that and ends green stores none for it.

The committed boundary remains the project’s promise. Use `02_config.md` § Which packages a changed data file runs to find readers. Check declarations and reuse with these commands.

- `fastgate check` stops with FG4016 on an entry that names a package or a program that no Rust target's workspace has, or a glob that matches no file: none that Git tracks and none on disk, so a glob over build output that Git ignores and a test reads passes once the build has written it. A glob into a Git submodule is not judged, because the checkout's index lists none of the submodule's files. It warns with FG4016 about each package that has a build script or is a proc macro and has no entry of its own, because its build can read files that no tool names. Name those that the boundary leaves out, or write an empty entry when there are none.
- For `[go]`, `fastgate check` stops with FG4016 on an entry that names a package that no Go target's tests are built from; when the entry names a folder, the message gives the import path it holds. It warns about each local package with cgo, SWIG or assembly, because a target built from it keeps no pass. When `go list` cannot list the packages without a download, it warns and checks no `[go]` entry.
- In about one run in a hundred, fastgate runs a reused target again and compares (FG6037).
- `--no-cache` runs everything.

### pytest, Bun, Vitest and Jest

For native test targets, use the target names from the project's config. The example covers the pytest target `api` and the Bun, Vitest or Jest target `ui`.

```toml
# .fastgate/reads.toml
[python]
api = ["contracts/**"]

[web]
ui = { reads = ["fixtures/**"], looks = ["optional"] }
```

Name extra files the suite, dependencies or installed plugins read. A named entry and the `"*"` entry for all targets of its language contribute together. An empty list adds nothing. Run `fastgate check` to catch a wrong target or an unmatched glob. It cannot tell whether the list is complete.

Treat the import scan as additional evidence. Default discovery, ambiguous imports, runtime hooks, custom arguments and plugins can all change what a suite reads. The scan cannot grant permission to omit a file from the project declaration. List non-code inputs explicitly and check surprising reruns with `fastgate why <target>`.

## Targets that always run

`fastgate why <target>` gives the reason. A target runs each time when:

- its command, or a script it starts, names `kubectl`, `ssh` or `scp`;
- its command, or a script it starts, names `docker`, `podman` or `nerdctl`, and the target has no `container-images` (§ Containers);
- its command chooses its own tests, such as `--lf`, `--changed`, `jest -o` or a script with `git diff --name-only`;
- it is a Vitest, Jest or Bun target whose `launcher` ends in `{args}`, because the project's own command picks its files;
- its command, wrapper, step or script names `fastgate db`, `wrap-db` or the variable of a database session. A target with `database` keeps its pass instead;
- it has a `case-wrap`, or an `[external]` tree feeds it;
- it runs through `conda`, `mamba` or `hatch`, whose environment fastgate cannot find. Name its Python instead;
- `PYTHONPATH` or `NODE_PATH` names a folder outside the checkout and the system's own folders;
- a Go module comes from a folder outside the checkout, or `GOFLAGS` has `-modfile`, `-overlay` or `-buildvcs=true`;
- a Rust target's Cargo settings or variables name a program by its bare name, such as `RUSTC_WRAPPER=sccache`, while `PATH` has a relative entry, such as `bin`, `.` or an empty one, because Cargo starts that program from more than one folder. A wrapper found that way also makes every run compile the checkout's own crates again. Give the program's whole path, or make the entry absolute;
- an installed package is a link to a folder outside the checkout, or a Python environment reads code from outside it, as an editable install of a package in another folder does. An editable package of the checkout itself counts (§ What counts as a change);
- the checkout holds another Git repository that is no submodule. Let Git ignore it, or name its exact path in `.fastignore`.
- a file that counts cannot be read, or is a link to a folder outside the checkout. On Linux and macOS, a file that your user may not open counts by its size and time instead, and an ignored folder that your user may neither list nor enter, such as a container's data, counts by itself. A glob that spells such a folder out keeps the target running, because something then reads it;
- the walk keeps more than 50,000 ignored entries across the checkout, fills a 65,536-entry directory buffer or runs out of time. The shared limit includes ignored files Git lists beside tracked files. Each retained entry counts once. Discarded entries can take time and buffer space but do not spend the entry budget. The run report and `fastgate why` name the folder where the walk crossed the limit. Check the inputs there before adding an anchored rule to `.fastignore`.
- On Windows, a walk that retains programs or file links still uses the earlier 50,000-entry listing limit. The available timestamps cannot reliably detect an in-place restore that preserves size and modification time.

## Named test resources

A resource file, every file it lists and its identity count in the pass of each target that uses it. When one changes, the whole target runs again, and `fastgate plan --changed main` names it. `plan` and `check` never run the identity command. `18_resources.md` § Inputs and identity says what to list, and what makes such a target run every time. Keep `container-images` for containers that the tests or a step start themselves.

## Containers

A database in Docker gives the same result each time when it starts empty from the same image. fastgate cannot tell from a script whether that is so. You say it, by naming the images:

```toml
# fastgate.toml
[step.stack]
command = ["docker", "compose", "--file", "compose.test.yaml", "up", "--detach", "--wait"]
inputs = ["compose.test.yaml"]   # without it, every ignored file of the checkout counts for each target that needs the step
```

```toml
# .fastgate/boundaries/backend.toml
paths = ["src/**", "tests/**", "pyproject.toml", "compose.test.yaml"]

[target.api]
runner = "pytest"
needs = ["stack"]
container-images = ["postgres:17", "redis:8"]
```

Start the containers in a step, as here. A step runs from the project's folder before its consumers. Shared preparation can repeat once if inputs move. It passes only when its command exits 0 and every process it started has ended, so the services must run outside it, as containers do. fastgate stops nothing that a step started, so make the command safe to run again, as `up --detach --wait` is. Do not start them in `wrap`, because `wrap` runs around each process of the target, and pytest starts one for each group of files.

The target then keeps its pass until one of the images has another ID, or anything else in its key changes. Include the Compose files and Dockerfiles in the boundary or the target’s `reads`, because an image name alone cannot describe how a container starts.

Set it only when each of these holds:

- Every run starts the containers fresh, as `docker run --rm` or `docker compose down -v` after the tests does. Or the tests set up all the data they read, so what an earlier run left changes nothing.
- The containers mount nothing from outside the checkout that a test depends on, because fastgate does not look there.
- The list is complete. When a Compose file moves to another tag, change the list too, because fastgate does not compare the two.
- An image that the checkout builds has a fixed name, through `image:` in the Compose file or `docker build -t`. Compose's own name holds the folder's name, which differs between worktrees.

Also name the images when the tests start containers from their own code, as Testcontainers does. fastgate does not see those containers, so without the list it keeps the pass although the image changed.

When a target with `container-images` has to run, it takes nothing from a tool's own cache of results made on another image: `go test` gets `-count=1`, added to the project's own `GOFLAGS`, and CTest programs run again. A step that such a target needs runs under the same rule. When `go env GOFLAGS` fails, a target or step whose command is `go` stops (FG6024). Any other command runs with `GOFLAGS` unchanged and a warning, and a target with `container-images` then keeps no pass.

fastgate asks `docker image inspect`, or the same of `podman` or `nerdctl` when the target's own command names that one, always in the target's own environment, because its tests can start containers themselves. A step's command only adds to that: an engine it names is asked as well, in the step's environment, and never replaces the target's. So a target whose only Podman use is in a step still needs Docker to answer for its images. It starts no container and pulls nothing. The target runs, and `cache.why` says why, when the engine does not answer within 5 seconds or has no such image. It also runs when the command picks another engine, with `--context`, `-H` or `DOCKER_HOST=` in its own words.

Known limit: when a step starts its containers through a helper that names no engine, such as a `start-db` script, and the step's environment reaches another Docker daemon than the target's, fastgate asks for the images only on the target's daemon. A change to the image on the step's daemon alone then keeps the pass. Give the step and the target the same `DOCKER_HOST`, or name the engine in the step's own command.

## Lint, format and typecheck units

Check `fastgate why <unit>` before investigating a `tsc` pass. If fastgate chose Bun, its version counts in the pass. The gate checks without saved compiler state. A failed check clears both kinds of passes and the saved state.

A `tsc`, `mypy` or `ty` unit keeps its pass when it ran over its full scope and found nothing, not even a note. These count:

- the content of the files its tool opens: TypeScript, JavaScript and JSON files and package patches for `tsc`, Python files and stubs for `mypy` and `ty`. A Rust or README edit therefore starts no typecheck;
- the unit's configs, whatever their ending, and the user's own config of the tool;
- the name of every other file. A new, renamed or deleted file of any kind makes the unit run, because an import may now lead elsewhere;
- each link, by the text it points at;
- the packages in `node_modules` for `tsc`, and those of the Python environment for `mypy` and `ty`;
- the tool, the unit's settings and every variable.

The unit stores no pass when the tool read a file that does not count, such as one outside the checkout, in a cache, in Cargo's `target` or under a `.fastignore` exclusion. `cache.why` names the file. A path in `tsconfig.json`, `mypy_path` or `PYTHONPATH` that leads out of the checkout does that on every run.

A Clippy unit keeps its pass too, under the same conditions, and starts no Cargo while nothing changed. `fastgate lint --no-cache` runs it fresh. These count for it:

- every file of the packages it builds and of the local packages they depend on, whatever its kind;
- what the build read beside them: a file that `include_str!`, `#[path]` or a build script takes from elsewhere, an ignored file, a variable that a build script names, and a local package outside the workspace;
- `clippy.toml`, the Cargo manifests, the lock file, the toolchain, the unit's settings and every variable;
- the name of every other file in the checkout, as for `tsc`, so a new file of any kind makes the unit run.

Trap: Cargo knows what a build script reads only from its `cargo::rerun-if-changed` and `cargo::rerun-if-env-changed` lines. A script that names one file and reads another keeps a pass that the other file cannot end, and Cargo itself would not run it again either. Name each file, or give the unit `cache-inputs = "never"`.

A rustfmt unit keeps its pass when it checked its full scope, as in `fastgate gate --all`, and found nothing. Its `.rs` files count, with each rustfmt config that applies to them, your own in the home included, the Cargo manifests that give the edition, the toolchain, the unit's settings, every variable, and the name of every other file in the checkout. A check of the changed files alone keeps no pass and uses none, but a finding there ends the pass of the full scope.

A `ruff`, `oxlint` or `oxfmt` unit keeps its pass too, when it checked its full scope and found nothing. These tools read more than the files they check: nested configs, ignore files, a file that an import leads to. So every file counts that Git lists, a docs page too, and every ignored file that counts for a test target (§ What counts as a change), with each config of the tool outside the checkout, your own in the home included, the files that say what Git ignores, the tool, its settings and the variables. For `oxlint` and `oxfmt` the installed packages count as well. An edit anywhere runs the unit again, which is quick with these tools; what you gain is that a gate with nothing changed ends at once.

A config of `oxlint` or `oxfmt` that leads out of the checkout leaves no pass, and `cache.why` names the place: an import in `oxlint.config.ts`, a path in `jsPlugins`, or what the `tsconfig.json` extends or names. Keep shared rules in the checkout or in an installed package. fastgate does not see a path that the config builds when it runs, such as `path.join("..", name)`.

Trap: a warning is a finding, also when it does not fail the unit. A unit that always prints one keeps no pass, so the gate runs it each time. Fix the warning, or turn its rule off in the tool's config.

For a unit, `cache-inputs = "declared"` acts like `"auto"`, and a rule with `ignore = true` leaves nothing out.

## A gate with nothing else to run

A test target or command unit with `cache-inputs = "never"` runs in every `fastgate run`, and in every gate that has anything to run. There is one exception: a whole `gate` in which everything else answers from its pass reuses the green result of such a target too, for 24 hours after the gate that ran it. A green `fastgate run` of the target keeps no such result. So a gate on an unchanged tree ends at once. Only targets with this key get this. A target without it that runs each time for another reason, such as `ssh` in its command (§ Targets that always run), runs in every gate too. If a result up to 24 hours old is good enough for it, set `cache-inputs = "never"` on it.

The gate says so in one line, with each target and the age of its result, and as `always_run_reused` in `--json`. `fastgate merge` prints the line too. When one unit of a rung has to run although nothing moved, such as one whose key cannot hold what it reads, the others run beside it. The gate names it in one line and as `always_run_again` in `--json` when it is a target with `cache-inputs = "never"` or a unit with a `command`, and `fastgate why <name>` says what to fix. For another test target, or a unit that runs a built-in lint, format or typecheck tool, the gate names nothing: look in `--json` for the one whose `cache.why` says that it keeps no pass. **It does not say that the target would pass now**: a service that stopped, a new advisory in a list on the network, Docker's state and the date are not checked again. When that matters, such as before a release, run `fastgate run <target>`, which starts these targets every time, or `fastgate gate --all --no-cache`, which runs everything.

The commands may call `git`, `docker`, `kubectl`, `ssh` or a database session: Git's state counts, and the rest may be up to 24 hours old. Trap: a command or a script it calls that holds an option such as `pytest --lf` or `--failed` runs every time, because a green run of only the tests that failed last says nothing about the others.

Any of these makes the target run again:

- a change of any file in the checkout, also one that no target names, and of any ignored file, by its size, time or mode. Only what `.fastignore` leaves out does not count;
- a change in Git's own state: a commit, a branch or a tag, also one made in another worktree, a setting, an attributes file, a new Git version;
- a red run of the target or of a step it needs, in any worktree and by any command;
- any other start of the target in this checkout, also one that was stopped or killed, or a green `fastgate run`. The old result goes before the target's first process starts, and only a green gate keeps a new one. A run stopped while it still waits in the queue started nothing, so the result stays;
- another fastgate program, or 24 hours. A reuse does not start the 24 hours again.

```toml
[target.secrets]
boundary = "repo"
runner = "command"
rung = "check"
command = ["gitleaks", "git", "--no-banner"]
cache-inputs = "never"   # its answer depends on the whole Git history
```

Traps:

- A target that writes into the checkout during its run, an ignored cache included, keeps no such result, and nor do the targets that ran beside it. `fastgate why <target>` names what moved. Name a cache that no check reads in `.fastignore`. That holds for a tool you run by hand too: a `.ruff_cache/` that your editor's Ruff writes makes the next gate run these targets again.
- A gate that built something moved ignored files. Its next gate runs these targets once more, and the one after ends at once.
- `[cache] reuse = false`, `gate --test-all` and `gate --test-target` neither use nor keep such a result. Nor does a unit of a lint or type tool with the key, such as Clippy: it runs each time.

## What fastgate does not see

A reused pass can be wrong when one of these decides the result. Give such a target `cache-inputs = "never"`, or use `--no-cache` after such a change:

- a running service, such as a container that a test starts or uses from its own code (§ Containers), or a database that the target's `database` does not name. This includes a test that skips itself when the service is down;
- the network, the date or the time;
- a file outside the checkout, such as `../sibling/data.json` or one in the home;
- for a target with a boundary, a file that Git lists and that the key leaves out, such as a file of another lane or a doc of its own lane, when a test reads it without a `paths`, `include` or `reads` line that names it;
- another branch, a deleted one too, and the settings in the repository's `.git/config`;
- the checkout's own path, such as its length or a space in it, because the worktrees share passes. For this one, `path-independent = false` on the target is enough: its passes then stay in their worktree;
- a file's time, and its mode, apart from whether it can be run;
- a `*.log` file that Git ignores, and what a link to a `.cache` folder leads to;
- the program of a mise wrapper (`[wrappers]`), such as a script outside the target's boundary, and what it reads. `FG4027` names the wrapper. A `[wrappers]` table in a config file with a name that only `.miserc.toml` gives goes unseen when that file names no tool;
- a variable that mise only takes away by a script (`_.source`) that unsets it, and behind a mise older than 2024.10.8 also by `false` in `[env]`. mise does not tell this, so it counts under `wrap = ["mise", "exec", "--"]` and not behind mise's shims;
- a program that a test starts by itself. The same goes for a program of another package in Cargo's `target/`, for a target with `runner = "rust"`. Name such a program in the target's `reads`, such as `reads = ["target/debug/app"]`, and it counts;
- a file in Cargo's `target/` that is no program, such as a type file that a generator writes there. Let the generator write it elsewhere;
- an installed package that a person edited by hand in `node_modules` or in a Python environment;
- an installed package that its installer wrote again with other content at the same version, when no record tells: after `bun install --force`, and for a Python package whose `RECORD` holds no hashes;
- a file in an ignored folder above 5,000 files or 256 MiB, when a tool changes the file and keeps its size and time;
- a change in an ignored folder that the tests write into, when it was made and undone during one run.

## How fastgate checks itself

| Code | What happened | What to do |
|---|---|---|
| FG6036, warning | a file of a reused target changed while the other targets ran, such as a program that one of them builds. The run started the target once at the end, and that result counts | Nothing. If each run writes the file and no test reads it, name it in `.fastignore` |
| FG6036, exit 3 | the same, and the run could not start the target at the end: another target was red, could not run or keeps no pass | Fix the other target and run again. The pass is deleted, so the next run starts the target |
| FG6037, warning | a fresh run gave another result than the stored pass | Trust the fresh result. Fix the flaky test, or find what decides it in § What fastgate does not see |
| FG6038, warning | an ignored file that was there when the target started changed while it ran, or a program read it and it changed during the run. What Cargo keeps for itself in a build folder, such as `.rustc_info.json`, and what CTest notes of its own calls, such as `Testing/Temporary/CTestCostData.txt`, never count here | Commit the `rewrites` line the warning prints if the target alone writes the file. When the last write came before the target started, the warning names the steps instead: name the file in the `outputs` of the step that writes it. Add the suggested path to `.fastignore` if no test reads it |
| FG2048, warning | a test opened an ignored file that no input names. Its content is now part of the pass | Restore it with a `!` rule in `.fastignore` if tests need it. Exclude it only if no check depends on it |
| FG2051, warning | some ignored files could not be watched while the test ran | Name the files tests read in `reads`. The pass is still stored |

- In about one run in a hundred, fastgate runs one reused target again, or the chosen cases of one, and compares the two results. An address in a case's name, or the order of a set in it, is no difference. On a difference it deletes every stored pass of the target. After a second difference within 30 days, the target reuses nothing for 30 days.
- A target that starts and does not end green loses its pass for the same files, also under `--no-cache`, `--filter` or `--case`: a failed case, a crash, a time cap, a process left running, a shared service that died, a fastgate process that was killed under it, or a failed step it needs. A lint or type check does too.
- That also holds when the whole run is killed at once after a case failed, and from the first red case on while the run still goes on. The run puts an empty file in its store before a target starts, and takes it away when the target ends green or only you stopped it. Any other run that finds the file with no owner treats the files as red once. A `--no-cache` run makes no such file: it ends the older pass right before it shows its first red case.
- On a full disk a failure still ends the older pass: fastgate deletes the target's passes when it cannot write the failure down, and no run that was under way at that moment stores a pass. While the store takes no new file at all, no stored pass answers, so each target runs, and the run says so with FG6047.
- When one of its files changed during such a run, a target loses its passes for the files at the start and for those at the end. Under `--no-cache` it loses every pass, because nobody knows the files it began with. Some files are checked beside the key: an ignored file that a test opened, a header outside the checkout, a file outside the boundary that a compiler read. An edit to one of them saves no pass, because the file can have been the old one while the test ran. So after a failure and an undo of such an edit, the target runs once more.
- A run with `--no-cache`, `--filter` or `--case` that ends green, or that you stop before a case of its target failed, leaves the pass of the whole target as it was. A lint or type check that you stop can lose its pass. A `--cache-shadow` run that you stop leaves none for the target it had started.
- `fastgate run --cache-shadow` runs every selected target fresh and reuses nothing. Each target's JSON row then has a `shadow` record. `eligible_ms` is the time that reuse would have saved. `agreement` says whether the fresh run proved the same pass, and `disagreed` means that fastgate missed a change. Use it before you trust reuse on a new project.

## Runs over a change: Rust and Go packages

After boundary selection, `gate` and `run --changed` can narrow a Rust target to the packages an edit reaches through Cargo’s graph. That holds for a target that sets none of `packages`, `features`, `lib`, `bins`, `tests`, `test`, `doc = true`, `filter`, `cwd`, `env`, `wrap` and `needs`, because fastgate then keeps the exact selection the config gives. A selected target that sets one runs all its configured packages. So does every target when Cargo gives no answer within 60 seconds, for example because another Cargo holds its lock. So keep those keys off the target that covers a whole workspace, and put them on smaller targets that name their `packages`. Such a pass answers only those packages, never a whole run. `[cache] reuse = "whole"` stores no such pass.

A Rust target's `data-readers` (`02_config.md` § Which packages a changed data file runs) lets a change to a data file run only some packages too. It only chooses the packages:

- No stored pass rests on it. The pass of a narrowed run still goes stale with any file of the target's, and it names the packages that ran. So a reader that the table misses is left out of that run, but nothing records that it passed.
- The next whole `fastgate run` after the change starts the target again, and the missed reader fails there.
- About one change in a hundred runs every package, to find a reader that the table misses. The files of the change decide which one, so the same change always gives the same answer. `fastgate plan --changed <ref>` then says so.

Go answers an unchanged package from its own saved result, and the report counts it in `cached_by_go`. A package runs again each time when its tests can read a file that Go does not see. That is so when its code starts other programs (`os/exec`), loads plug-ins, calls C or the system directly, or names a path outside the module. The target's log says why. `--no-cache`, `--case`, a `wrap` on the target, and `-count`, `-exec` or `-coverprofile` in `GOFLAGS` also make Go run every test.

In a run with `--changed`, such a Go package is left out when all of this holds:

- the change holds only `.go` files, none of them below a `testdata` folder;
- no string in the code names a tool that can build Go source, such as `"go"`, `"make"` or `"sh"`, or a path outside the module;
- no Go target, and no target with parts, has a step in `needs`.

This can hide a failure when the started program reads Go source that the change does not hold. Run `fastgate run` without `--changed` to rule that out. It runs those packages.

## Declared inputs (`cache-inputs = "declared"`)

fastgate checks folder revisions for every form of declared read. List optional files too. For example, `reads = ["settings/override.json"]` lets a pass cover the file's absence while the path is plain. Creating the file invalidates the pass. If a declared read appears during the command, fastgate stores no pass. During a command, fastgate checks the file’s containing folder or the nearest existing parent for a missing path. For a directory or glob, it checks folders where an input could appear, including through links and when the glob initially matches nothing. If a folder changes, fastgate stores no pass because a temporary input could have come and gone. A broken link cannot establish absence. Give fastgate a resolvable path before expecting reuse.

A target that must run fresh, for example because a shared step starts a service with outside state, still checks the step's file inputs before using its staged files. So does a part that two selected targets run after different steps. After the same steps, or none, one pass answers for both. When the part is red for one of the two, the run stores no pass of it. Neither case allows a stored pass to stand in for that execution.

With `"declared"`, the project promises to name the target’s inputs. The target still needs a boundary. Account for the files that the target reads indirectly, such as paths reached through `CARGO_MANIFEST_DIR/..`, because the runtime watch cannot prove the list complete.

You must name these in `reads`:

- each file that a test opens outside its packages, including files Git ignores. A tracked file that a `[[rule]]` gives to the target counts already (`02_config.md` § Selection: from changed paths to targets);
- a file that only documentation tests read, when it is outside the package or Git ignores it;
- a file in the checkout that the build script of a registry or vendored package watches. Run `touch` on it after an edit that keeps its old time, because Cargo does not run that script again otherwise.

Each step in `needs` must name its `inputs`, or the target runs fresh. A package in a submodule or a nested repository is refused.

You need not name these, because fastgate finds them itself:

- for Rust: the packages the target tests, every local package they reach by path, the workspace's `Cargo.toml` and `Cargo.lock`, Cargo's configs and the `rust-toolchain` file;
- every file that the compiler or a build script read, also an ignored one;
- for CMake: every file that its compilers, CMake itself and the project's `file()` calls read;
- the files behind a link to a folder inside a package, those behind each further link in that folder, and the text of a link to a folder that Git ignores, whatever its name.

No pass is stored, and the reason names the cause, when:

- a link in a package leads outside the checkout;
- a build script watches a folder with more than 10,000 files, a `.git` folder or the build output;
- a test or a build script writes into a folder that the build script watches;
- a build script or a crate of the project reads a variable that does not count, such as `OLDPWD`, `TMPDIR` or `CARGO_BUILD_JOBS`.

A registry or vendored crate that reads such a variable is not checked, so use `--no-cache` after you change the variable.

## Cargo's blind spots

Cargo decides by file times whether a crate is fresh. fastgate also compares the contents, and rebuilds a crate of the project that does not match. A crate that plain `cargo` built is compiled once more at the first fastgate run.

Some changes stay hidden from both. `reads` does not help, because Cargo would not build again either:

- a file that a build script reads, or a prebuilt library that it links, without a `rerun-if-changed` line. Add the line;
- a variable that a build script reads without a `rerun-if-env-changed` line. In a shared build folder, the value of another worktree's run can stand. Add the line;
- a file that a proc macro reads without telling the compiler;
- a vendored package that a person edited by hand. Use a `[patch]` path instead;
- a new `foo/mod.rs` beside `foo.rs`. The compiler refuses it only when it next builds the crate.

Go has one too. After an edit to a C header outside the package's folder, run with `--no-cache`, because Go can reuse the old build of a package with cgo or assembly. When Go's own C code reads that header, through a `CC`, `CGO_CFLAGS` or include path setting, `--no-cache` does not rebuild it either, so a passing run shows nothing about the new header.

## What the worktrees of one repository share

Every worktree of one repository is the same project, because fastgate names a project by its Git common directory. `fastgate status` prints the project's ID after the checkout path, so you can compare two worktrees.

Two separate clones are two projects and share nothing. The same `[general] id` in both makes them one project for the queue's turns and for what earlier runs needed, but not for passes: a pass answers only in the clone that earned it and in that clone's worktrees.

| Shared | How |
|---|---|
| Passes | A pass answers in every worktree whose files, tools, packages and variables are the same, for a test target, a command unit and a lint or type unit alike. Set `path-independent = false` on a target whose result depends on the checkout's own path |
| What a run needs | The memory, the threads and the time that a run in one worktree took decide what a run in another asks for (`06_queue-and-status.md`) |
| Rust builds | Linked worktrees take turns on build folders in fastgate's home, so a new one compiles no outside crate again (`02_config.md` § Rust targets) |
| Go builds | The build cache lies at `cache/<project>/go` in the home. `trimpath = false` or your own `GOCACHE` changes this |

| Not shared | Why |
|---|---|
| A pass whose build read a file outside the worktree, other than one in a system folder such as `/usr` | That file can differ for another worktree |
| The result a gate keeps for a target with `cache-inputs = "never"` | It counts everything in its own checkout, so the first gate in a new worktree runs the target |
| CMake builds | Each checkout and each set of options has its own folder at `cache/<project>/cmake` in the home, so a new worktree builds once. It takes every C and C++ object that another worktree of the project already compiled from fastgate's store, at `cache/<project>/cmake/compiled` |
| `fastgate status` and `fastgate last` | They show this worktree's runs only |
| `fastgate.local.toml` | It holds one person's settings for one checkout, and Git ignores it |

## The run graph

From 0.8.1, fastgate keeps a run graph of each project: what each check read, found and gave. For now it decides nothing. The kept passes still say what a run answers and what it runs, and the graph is asked beside them. From 0.9.1 a machine can let it decide (§ Let the graph decide).

- `[cache] run-graph` in the global `fastgate.toml` is `"beside"` by default. `"off"` writes nothing and asks nothing, and `"decide"` lets the graph say what runs, for every project on the machine. A project cannot set it (FG2018).
- The graph lies in fastgate's home at `run-graphs/<name>-<hash>`. It belongs to a repository and the project's folder in it. So all worktrees share one, and a second clone has its own, also when both have the same `[general] id`.
- Each target and check that ran gives one row: the files, tools and settings that its result rests on, what was asked of it, how it was built, which cases and test programs it found, what the checkout's files were, and how it ended. A failure is in the graph before the run tells you. A run with `--no-cache` writes only which targets ended red.
- A run that its passes answer writes nothing. Only when a worktree takes a result over for the first time, the graph notes which one it used. That gives the result no new age.
- A row names the image of each container by its ID, and says of each resource whether the image or the settings changed. Of versions, variables, settings and the text of a `--filter` or `--case` it keeps only a keyed digest, so no secret of theirs stands in it. The name of a file or a target that holds the value of a secret variable stands there masked, as in the logs.
- A green target that shares a service with others gets its row once the service has ended well, as its pass does. A red one gets it at once.
- What fastgate does not know yet stands in no row: the content of a test program, and all that a target wrote.
- Each run asks the graph what it would have done with a target and lays that beside what the passes did. `run_graph` in `--json` counts the results, `targets[].cache.graph` holds the comparison of one target, and `fastgate why <target>` shows it in one line (`08_json-and-exit-codes.md`). The normal output says nothing of it, and you need not act on it. `fastgate analyze graph` adds up the comparisons of many runs (`19_analyze.md`). Runs with `--no-cache` compare nothing, and neither do targets with `--filter` or `--case`.
- `WRONG GREEN` in `run-graph.log` or in `fastgate why` means that the graph would have called a target green that then ended red over the same files. The run told you the red, so nothing was missed. It is a fault in fastgate: report it with that line and the target's `cache.graph`.
- Where a run does not know one of these things, it writes no row. A target that always runs has none, because nothing says what it reads. Neither has a build that broke off, such as Clippy after a compiler error, because nobody knows what else it would have read. Its failure still counts.
- Whatever ends a stored pass ends the graph's result with it, also when nobody could tell the graph: a failure in a run that could not write the graph, one of an older fastgate, or a stored pass that a fresh run contradicted (FG6037), also when an older fastgate did that and only deleted the target's passes. Like a pass, a result over 30 days old does not answer. fastgate 0.6.0 and 0.6.1 keep their failures under other names, so neither the passes nor the graph of a newer version know of them.
- What a killed run had started counts as a failure in the graph, because nobody knows what it saw. No older result of that work answers, and the next run of it counts again. While another run of the same work goes on, nothing is compared, and the reason is "another run of this work has not ended yet".
- Trouble with the graph never fails, stops or reddens a run. The run goes on without it, and one line in `run-graph.log`, beside the logs of its targets, says why. A damaged graph is begun anew, and its files stay once in the graph's folder under `1-spoiled`. Only that project loses its graph's history.
- Its folder comes with the first run that starts something, so a project that nothing ran in has none. `fastgate projects` shows its size under `graph`, and `fastgate projects remove` takes it along.
- A graph that no run used for 31 days, a day more than `[retention] cache-days`, goes by itself, and one whose repository is gone goes after a week.
- Nothing inside a graph is removed. Once a day, after a run's answer, one that takes over 100 times the room of the newest result of each target and check, with some room for its lists of files, is begun anew, and a line says so. The new one takes over the newest green result of each target and check, unless a failure ended it or that target runs just then. The rest can only make checks run again.

### Let the graph decide

`[cache] run-graph = "decide"` in the global `fastgate.toml` is for trying it out, from 0.9.1 on. Then only a green result in the graph answers a target, and `cache.why` says "the run graph decides, and …" where a kept pass would have answered and the graph did not.

- The kept passes are still written and looked up, so the way back is to set the key to `"beside"`. Either change starts nothing by itself, and a failure that a run saw before it counts after it. From 0.9.1 that holds for every setting that only says how the machine works, such as `[reserve]`, `[retention]` and `general.check-updates`: no kept pass counts it.
- It answers more: the graph keeps older results of a target too, so going back to files that were green within 30 days answers at once. The clean-up of passes and `[retention] max-pass-bytes` do not take these results away.
- It is stricter in three cases, which cost time and never a wrong answer. A target runs while another run of the same work has not ended. A Rust target that you run alone takes the result of its group's build only while the build folder still holds that build, where a kept pass answers in that checkout either way. And all runs once when its graph was damaged.
- A result answers only when it says how many cases it had. One that 0.8.1 or 0.9.0 wrote does not, so its target runs once.
- The kept passes still decide for a target that always runs, for `fastgate plan`, `--cache-shadow` and `cache-inputs = "never"`, for the tests that a CMake target keeps passes of one by one, and for a gate's stored answer for a whole commit.

## Cleaning up

- `fastgate cache status` lists what each project stores, with its build folders.
- To remove a whole project with its history, use `fastgate projects remove` (`03_commands.md` § `fastgate projects`).
- A run removes the oldest passes by itself when the project holds too many (`02_config.md` § Room for stored passes).
- `fastgate cache prune` shows what manual cleanup would remove, and `fastgate cache prune --apply` removes it. `--project <id>` limits either one, and `fastgate cache status --project <id>`, to one project.
- A manual prune also removes every shared Rust build folder that no run holds, so the next run fills a new one.
- From 0.8.1, two settings in the global `fastgate.toml` say how many days fastgate keeps what it wrote. Once a day, after an answer, it removes what is older. Change them only when the user asks, because they hold for every project on the machine:
  - `[retention] history-days` (`90`, 7 to 365) is for the kept runs, their failures and the sums per day that `fastgate analyze`, `fastgate improve` and the live view read. Raise it to compare over a longer time. Only days with runs count, and the newest 50 runs of each target stay.
  - `[retention] cache-days` (`30`, 1 to 30) is for what a later run makes again: passes, logs, reports, run graphs, and the build folders in fastgate's home that nobody used. Lower it when the disk is small. The newest pass of each target stays until it is 30 days old, and more than 30 is refused, because no pass answers for longer.
- `fastgate projects` shows beforehand what the next clean-up takes of each project, under `next clean-up` and in `next_cleanup` of `--json`. After you lowered a number, look there before the next run.
- Once a day, after an answer, fastgate removes the build folders in its home that nobody needs, of every project: the folder of a lint, a typecheck or a CMake build whose checkout is gone, and each of these, a shared Rust build folder and a project's shared C and C++ objects after `cache-days` without use. It never touches a project's own `target/`, `node_modules` or output, except for old incremental Rust builds (below). One line on stderr says how many went and their size. The same look removes old temporary projects and run graphs that nobody needs (§ The run graph), and takes about two seconds at most. The next answer goes on with what is left.
- When it is not sure, a folder stays. A checkout on a drive that is not mounted, or on a network share, does not count as gone. When a container and its host share a home, neither calls the other's checkout gone. A clock can be wrong, so a folder that nobody used goes only when two looks, at least a day apart, find it unused. That holds for `fastgate cache prune` too.
- When a disk is below its floor, the run that would be refused does that cleanup first. If the disk is still below, more build folders in fastgate's home go, one at a time: the one unused longest first, and of those last used on the same day the largest. A build of the last 24 hours goes only when no other is left, and one that a run holds never. After that, the refusal names `fastgate cache prune`, which lists each folder with its checkout. "Checkout not known" marks a folder of fastgate 0.7.0 or older. It goes after `cache-days` without use, and never while a program has a file in it open.
- Cargo never removes the old builds in a `target/incremental` folder, and they can reach tens of GB. After a run or a lint has given its answer, at most once a day, fastgate removes there what no build wrote for two days, or the days `[retention] old-builds-after-days` sets. It keeps the newest eight builds of each crate, or `old-builds-keep`, and waits for no running build. It does so in the checkout's own `target/`, in the shared build folders and in those of lints, on Linux only.
- `fastgate cache status` shows the size of those builds and how much is old. In a checkout that only plain Cargo builds, run `fastgate cache prune --apply` to remove the old ones. `[retention] old-builds-after-days = 0` in the global `fastgate.toml` turns both daily cleanups off, and the one at the disk floor. Then only `fastgate cache prune --apply` removes builds, those unused for two days among them.
