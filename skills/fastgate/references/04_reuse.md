# When a pass is reused, and when a target runs again

fastgate stores each pass with everything that can decide it. While none of that changes, the target answers from the stored pass, in any worktree of the repository. The output then says `reused from the last pass, nothing ran`. This is on by default and needs no setting.

## Contents

- A target runs every time?
- What is reused
- Turn on the reuse of test files and single cases
- Single Rust cases
- What counts as a change
- Targets that always run
- Typecheck units
- What fastgate does not see
- How fastgate checks itself
- Vitest and Jest: the test files an edit can reach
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
   | `x` appeared during the command, or changed during the command | Write `x` to a temporary folder. Or, if no test reads `x`, add it to `.gitignore` and to `[cache] exclude` |
   | the ignored `x` changed during the command | Add the name the message gives to `[cache] exclude`, if no test reads it |
   | `x` was written during the command and holds what it held before | Run once more. When the next run writes `x` too, its pass is stored |
   | the target always runs, because `docker` has a state that no file shows | Name the images in `container-images`, if § Containers allows it |
   | the images in `container-images` are not all known | The message ends with the command that failed. Start Docker, or pull the image. A first run that pulls it stores no pass, the next one does |
   | the target always runs, because `ssh` or `kubectl` has a state that no file shows | Leave it. fastgate cannot see that state, so it runs the target each time |
   | the target sets `cache-inputs = "never"` | Remove the key, if files alone decide the result |

3. Run the target twice. The second run must say `reused from the last pass, nothing ran`.

Never exclude a file that a test reads, because fastgate would then reuse a pass after that file changed.

Look at the other targets too. A target that writes into a shared folder makes every target that reads the folder run again, so fix the writer.

## What is reused

| Check | Reused |
|---|---|
| a whole test target of any runner, and each part of a `parts` target | yes |
| the packages of a Rust target that an edit reaches | yes, for those packages alone |
| each test file of a Vitest or Jest target that an edit does not reach | only with `[cache] reuse = "opened"` |
| a Rust case in a target that runs | only with `[cache] reuse = "opened"`, on Linux, while nothing that the case opened changed |
| a `tsc`, `mypy` or `ty` unit | yes |
| a lint or format unit, and a Clippy unit | no, it runs each time |
| a run with `--filter` or `--case` | no |

| To turn reuse off for | Use |
|---|---|
| one run | `--no-cache` |
| one target or unit | `cache-inputs = "never"` |
| the whole project | `[cache] reuse = false`, which `--cache` does not override |
| the packages of a Rust target, but not whole targets | `[cache] reuse = "whole"` |

- A pass with a retried case is never stored.
- fastgate looks for a pass before it starts the steps in `needs`, so a reused target starts no step.
- A run whose targets are all reused takes no share of the machine. It ends at once, also on a full machine, and reports `width` 0.

## Turn on the reuse of test files and single cases

`[cache] reuse = "opened"` keeps the result of each Vitest or Jest test file and each Rust case that an edit does not reach. Without it, fastgate records nothing, and every test file and case of a target that runs runs. It is a trial: a few known cases can still keep a wrong pass, such as a folder link that now points elsewhere, and they are being fixed. Turn it on only where a wrong pass costs little, and use `--no-cache` before a merge.

```toml
[cache]
reuse = "opened"
```

## Single Rust cases

With `reuse = "opened"`, on Linux, fastgate records which files each Rust case opens, looks for and lists, also in the programs that the case starts. A later run skips the case when its test program is the same file, its environment and toolchain are the same, and each recorded path still holds what it held. The case keeps its result and its time in the report.

So an edit to a data file, a snapshot or a document runs only the cases that read it. An edit to Rust code runs every case of each test program that Cargo builds again.

Read `targets[].kept_cases` in the JSON report:

| Field | What it says |
|---|---|
| `cases` | how many cases kept their result |
| `ran` | why the others ran, with a count for each reason |
| `always` | how many of those run every time, because no record can hold what they do |
| `off` | why this machine records nothing, so that every case runs. macOS and Windows have no recorder yet, and some containers refuse the one for Linux |

- These cases run every time: one that writes into the checkout, uses the network or a socket of another program, or reads what another test left in the temporary folder. Give a test a temporary folder of its own, and fastgate can skip it.
- A target with `database` or `case-wrap` has no records.
- Recording adds about half a millisecond to a short case. fastgate records a case only when it has no record that holds.
- A case that fails while it is recorded runs again without the recorder, and that run decides. When it then passes, fastgate does not record it again until its test program changes.
- Each kept case has a chance of one in a hundred to run all the same, as a check. When it fails, fastgate deletes every stored result of the target and gives warning FG6037.

## What counts as a change

By default (`cache-inputs = "auto"`) the whole checkout counts, also what lies above the project's own folder. An edit to any of it makes the target run. When you undo the edit, the old pass holds again.

**Files in Git.** Every file that Git tracks or would add counts by its content. A new untracked file counts too, unless Git ignores it.

One file does not count: the file that this command's own output goes to, as in `fastgate run > out.txt`. That holds only when Git does not track the file and it is empty when the run starts. A file that already holds text and that `>>` adds to counts. The file of `| tee out.txt` counts too, because fastgate cannot see who writes it. Put such files outside the project or in `.gitignore`.

**Files that Git ignores.**

- A folder of up to 5,000 files and 256 MiB counts by content. A larger one counts by path, size and time.
- Reports and state that tools keep for themselves do not count: `coverage`, `test-results`, `.cache`, `__pycache__`, `.pytest_cache`, `.turbo`, `.gradle`, `.idea` and `*.log`. In Cargo's `target`, only the programs count.
- A folder counts when it is empty or holds only files that do not count. A test that writes into `out/` fails in a worktree without it, so such a worktree runs the target once for itself.
- For a Rust or Go target, only ignored files inside its own packages count. Other ignored folders are not watched, such as a `web/dist` that a Rust server serves. `fastgate why <target>` names them. When a test reads one, name it in the target's `reads` or `include-ignored`.

**Installed packages.** `node_modules`, `vendor` and a Python environment count by the package manager's own record of them. Code that a tool generated into a dot folder of `node_modules` counts by content.

**Programs and settings.**

- the target's settings and every variable it sees, apart from the threads and memory it is given;
- the programs that the command, its `wrap` and its steps start by their first word. Behind a version manager such as mise, pyenv or rustup, the version it picks counts;
- for a command, also each common tool on `PATH`: shells, Git, compilers, `make`, `cmake`, `ninja`, `node`, `npm`, `pnpm`, `yarn`, `bun`, `deno`, `tsc`, `python`, `uv`, `go`, `cargo`, `rustc`, `java`, `mvn`, `dotnet`, `swift`, `ruby`, `perl`, `php`, `just` and `mise`;
- the state of Git, when a script of the command, a step or a wrapper mentions `git`. Such a target runs again after each commit;
- the settings in the home of `git`, `go`, `cargo`, `npm`, `pnpm`, `yarn` and `bun`, when the command mentions the program. They count by size and time, and fastgate never opens them;
- for Go, each file that its packages are built from, and the version of each other module;
- for pytest, its settings file and the `conftest.py` files above the checkout, when the checkout has no settings of its own;
- for CMake, each file that a compiler, CMake itself or the project's `file()` calls read, also outside the checkout.

**To leave something out**

| What | Write |
|---|---|
| files that no test reads, such as docs | a rule with `ignore = true`. A target that names such a file in `reads` still counts it |
| a file or folder name that tests or editors write, and that Git does not track | `[cache] exclude = ["report.xml"]` |
| credential files | `[cache] exclude = [".env"]` |

fastgate never opens a `.env` file. A tracked, unchanged one counts by Git's ID of its content. Any other one counts by path, size and time, so another worktree runs the target again until `exclude` names it.

## Targets that always run

`fastgate why <target>` gives the reason. A target runs each time when:

- its command, or a script it starts, names `kubectl`, `ssh` or `scp`;
- its command, or a script it starts, names `docker`, `podman` or `nerdctl`, and the target has no `container-images` (§ Containers);
- its command chooses its own tests, such as `--lf`, `--changed`, `jest -o` or a script with `git diff --name-only`;
- its command, wrapper, step or script names `fastgate db`, `wrap-db` or the variable of a database session. A Rust target with `database` keeps its pass instead;
- it has a `case-wrap`, or an `[external]` tree feeds it;
- it runs through `conda`, `mamba` or `hatch`, whose environment fastgate cannot find. Name its Python instead;
- `PYTHONPATH` or `NODE_PATH` names a folder outside the checkout and the system's own folders;
- a Go module comes from a folder outside the checkout, or `GOFLAGS` has `-modfile` or `-overlay`;
- an installed package is a link to a folder outside the checkout, or a Python environment reads code from outside, as an editable install does;
- the checkout holds another Git repository that is no submodule. Let Git ignore it, or name it in `exclude`;
- a file that counts cannot be read, or is a link to a folder outside the checkout;
- the ignored folders hold more than 50,000 entries, or take too long to look through. The reason names the largest one and the line that leaves it out.

## Containers

A database in Docker gives the same result each time when it starts empty from the same image. fastgate cannot tell from a script whether that is so. You say it, by naming the images:

```toml
[target.api]
runner = "pytest"
wrap = ["scripts/with-stack.sh"]
container-images = ["postgres:17", "redis:8"]
```

The target then keeps its pass until one of the images has another ID, or anything else in its key changes. Compose files and Dockerfiles are files of the checkout, so they count already. With `cache-inputs = "declared"`, name them in `reads`.

Set it only when each of these holds:

- Every run starts the containers fresh, as `docker run --rm` or `docker compose down -v` after the tests does. Or the tests set up all the data they read, so what an earlier run left changes nothing.
- The containers mount nothing from outside the checkout that a test depends on, because fastgate does not look there.
- The list is complete. When a Compose file moves to another tag, change the list too, because fastgate does not compare the two.
- An image that the checkout builds has a fixed name, through `image:` in the Compose file or `docker build -t`. Compose's own name holds the folder's name, which differs between worktrees.

Also name the images when the tests start containers from their own code, as Testcontainers does. fastgate does not see those containers, so without the list it keeps the pass although the image changed.

fastgate asks `docker image inspect`, or the same of `podman` or `nerdctl` when the command names that one. It starts no container and pulls nothing. The target runs, and `cache.why` says why, when the engine does not answer within 5 seconds or has no such image. It also runs when the command picks another engine, with `--context`, `-H` or `DOCKER_HOST=` in its own words.

## Typecheck units

A `tsc`, `mypy` or `ty` unit keeps its pass when it ran over its full scope and found nothing, not even a note. These count:

- the content of the files its tool opens: TypeScript, JavaScript and JSON files and package patches for `tsc`, Python files and stubs for `mypy` and `ty`. A Rust or README edit therefore starts no typecheck;
- the unit's configs, whatever their ending, and the user's own config of the tool;
- the name of every other file. A new, renamed or deleted file of any kind makes the unit run, because an import may now lead elsewhere;
- each link, by the text it points at;
- the packages in `node_modules` for `tsc`, and those of the Python environment for `mypy` and `ty`;
- the tool, the unit's settings and every variable.

The unit stores no pass when the tool read a file that does not count, such as one outside the checkout, in a cache, in Cargo's `target` or in `[cache] exclude`. `cache.why` names the file. A path in `tsconfig.json`, `mypy_path` or `PYTHONPATH` that leads out of the checkout does that on every run.

For a unit, `cache-inputs = "declared"` acts like `"auto"`, and a rule with `ignore = true` leaves nothing out.

## What fastgate does not see

A reused pass can be wrong when one of these decides the result. Give such a target `cache-inputs = "never"`, or use `--no-cache` after such a change:

- a running service, such as a container that a test starts or uses from its own code (§ Containers), or a database that the target's `database` does not name. This includes a test that skips itself when the service is down;
- the network, the date or the time;
- a file outside the checkout, such as `../sibling/data.json` or one in the home;
- another branch, a deleted one too, and the settings in the repository's `.git/config`;
- a file's time, and its mode, apart from whether it can be run;
- a `*.log` file that Git ignores, and what a link to a `.cache` folder leads to;
- a program that a test starts by itself. The same goes for a program of another package in Cargo's `target/`;
- a file in Cargo's `target/` that is no program, such as a type file that a generator writes there. Let the generator write it elsewhere;
- an installed package that a person edited by hand in `node_modules` or in a Python environment;
- a file in an ignored folder above 5,000 files or 256 MiB, when a tool changes the file and keeps its size and time;
- a change in an ignored folder that the tests write into, when it was made and undone during one run.

## How fastgate checks itself

| Code | What happened | What to do |
|---|---|---|
| FG6036, exit 3 | a file of a reused target changed while the other targets ran | Run again. The pass is deleted, so the next run starts the target. If each run writes the file and no test reads it, name it in `[cache] exclude` |
| FG6037, warning | a fresh run gave another result than the stored pass | Trust the fresh result. Fix the flaky test, or find what decides it in § What fastgate does not see |
| FG6038, warning | an ignored file changed while the target ran, as it did in the run before | Add the name the warning gives to `[cache] exclude`, if no test reads it |

- In about one run in a hundred, fastgate runs one reused target again and compares the two results. It does the same with one kept test file of a Vitest or Jest target. On a difference it deletes every stored pass of the target. After a second difference within 30 days, the target reuses nothing for 30 days.
- A target that fails loses its pass for the same files, also under `--no-cache`, `--filter` or `--case`.
- `fastgate run --cache-shadow` runs every target fresh and reuses nothing. Each target's JSON row then has a `shadow` record. `eligible_ms` is the time that reuse would have saved. `agreement` says whether the fresh run proved the same pass, and `disagreed` means that fastgate missed a change. Use it before you trust reuse on a new project.

## Vitest and Jest: the test files an edit can reach

With `[cache] reuse = "opened"`, after an edit, a target with `runner = "vitest"` or `runner = "jest"` runs only the test files that the edit can reach. The others keep the result of their last green run. Without that setting every test file runs. The first green run records what each test file really read, looked for, listed and imported. A later run compares that with the checkout.

The report says `12 test files reused`. With `--json`, each target's `kept_files` holds:

| Field | Meaning |
|---|---|
| `files`, `cases` | how many test files kept their result, and how many test cases they hold. `cases.passed` of the run counts those too |
| `always` | how many test files run every time |
| `why` | why no test file could keep its result, or null |

Every test file runs after a change of a config file, `package.json`, a lock file, an installed package, a link, the environment or the target's settings.

When `files` stays 0 or `always` is high, look here:

| Cause | What to do |
|---|---|
| `why` names the tool's version | Nothing, or use a recorded version: Vitest 4.1.12, 5.0.3 and 5.1.2, Jest 29.7.0 and 30.5.2. Others run every test file |
| the test files share one process: `isolate: false` or a `vm` pool in Vitest | Every test file runs. Change that setting only if the project wants it for its own reasons |
| coverage, browser mode or Vitest's type tests | Leave them off in the target that agents run often |
| the target names its own `executable` | Remove the key, if the tool in `node_modules` will do |
| ts-jest checks types | It reads the whole program, so any source edit runs every test file. `isolatedModules` in its options ends that, when a typecheck unit checks the types |
| a test file starts a program or a worker thread, or uses `node:sqlite`, a native addon or `import.meta.glob` | It runs every time, because no record can hold what it reads. Put such tests in files of their own |

pytest and Bun do not have this. Their targets keep their pass only as a whole.

## Runs over a change: Rust and Go packages

`gate` and `run --changed` run only the packages of a Rust target that an edit reaches, when the target names no `packages`. Such a pass answers only those packages, never a whole run. `[cache] reuse = "whole"` stores no such pass. With `reuse = "opened"`, the records of single Rust cases serve both kinds of run.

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

With `"declared"`, an edit elsewhere in the checkout keeps the pass. It is a promise that the target reads nothing in the checkout outside its packages, its `reads` and its `owns`. Use it only when you can keep that promise, because fastgate cannot see a file that a test opens while it runs, such as one through `CARGO_MANIFEST_DIR/..`.

You must name these in `reads`:

- each file that a test opens outside its packages. If Git ignores the file, name it in `include-ignored` too;
- a file that only documentation tests read, when it is outside the package or Git ignores it;
- a file in the checkout that the build script of a registry or vendored package watches. Run `touch` on it after an edit that keeps its old time, because Cargo does not run that script again otherwise.

Each step in `needs` must name its `inputs`, or the target runs fresh. A package in a submodule or a nested repository is refused.

You need not name these, because fastgate finds them itself:

- for Rust: the packages the target tests, every local package they reach by path, the workspace's `Cargo.toml` and `Cargo.lock`, Cargo's configs and the `rust-toolchain` file;
- every file that the compiler or a build script read, also an ignored one;
- for CMake: every file that its compilers, CMake itself and the project's `file()` calls read;
- the files behind a link to a folder inside a package.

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

Go has one too. After an edit to a C header outside the package's folder, run with `--no-cache`, because Go can reuse the old build of a package with cgo or assembly.

## What the worktrees of one repository share

Every worktree of one repository is the same project, because fastgate names a project by its Git common directory. `fastgate status` prints the project's ID after the checkout path, so you can compare two worktrees.

Two separate clones are two projects and share nothing. Give both the same `[general] id` when they should share passes and limits.

| Shared | How |
|---|---|
| Passes | A pass answers in every worktree whose files, tools, packages and variables are the same. Set `path-independent = false` on a target whose result depends on the checkout's own path |
| The project's limits | `[share]` caps what all worktrees hold at once (`06_queue-and-status.md`) |
| Rust builds | Linked worktrees take turns on build folders in fastgate's home, so a new one compiles no outside crate again (`02_config.md` § Rust targets) |
| Go builds | The build cache lies at `cache/<project>/go` in the home. `trimpath = false` or your own `GOCACHE` changes this |

| Not shared | Why |
|---|---|
| A pass whose build read a file outside the worktree, other than one in a system folder such as `/usr` | That file can differ for another worktree |
| Lint, format and Clippy results | These units always run, in every worktree |
| CMake builds | Each checkout and each set of options has its own folder at `cache/<project>/cmake` in the home, so a new worktree builds once. It takes every C and C++ object that another worktree of the project already compiled from ccache, at `cache/<project>/cmake/ccache` |
| `fastgate status` and `fastgate last` | They show this worktree's runs only |
| `fastgate.local.toml` | It holds one person's settings for one checkout, and Git ignores it |

## Cleaning up

- `fastgate cache status` lists what each project stores, with its build folders.
- `fastgate cache prune` shows what can go, and `fastgate cache prune --apply` removes it. Passes go only then, oldest first, above `[retention] max-pass-bytes` in the global `fastgate.toml` (default 512 MiB per project).
- A prune also removes every shared Rust build folder that no run holds, so the next run fills a new one.
- fastgate removes a shared Rust build folder, a CMake build folder or a project's shared C and C++ objects by itself after 30 days without a run.
- Cargo never removes the old builds in a `target/incremental` folder, and they can reach tens of GB. After a run of a Rust target has given its answer, at most once a day, fastgate removes there what no build wrote for two days. It keeps the newest eight builds of each crate, waits for no running build and takes about two seconds at most. It does so in the checkout's own `target/` and in the shared build folders, on Linux only.
- `fastgate cache status` shows the size of those builds and how much is old. In a checkout that only plain Cargo builds, run `fastgate cache prune --apply` to remove the old ones. `[retention] clean-old-builds = false` in the global `fastgate.toml` turns the daily cleanup off.
