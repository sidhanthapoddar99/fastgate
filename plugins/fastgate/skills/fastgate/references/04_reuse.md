# When a pass is reused, and when a check runs again

fastgate keeps the pass of each test and each check, with everything that it read. While nothing of that changes, the pass answers and nothing starts: `reused from the last pass, nothing ran`. This is on without any setting. It rests on one thing that you must get right: **every file that a test reads must count**, else an edit to it leaves an old pass standing.

## Contents

- A check runs every time?
- What a check counts
- Files that a test reads and nobody named
- Files that a run writes
- What is reused, and by whom
- A run with `--filter` or `--case`
- Checks that always run
- Containers
- A full run with nothing else to do
- What fastgate does not see
- How fastgate checks itself
- Cargo's blind spots
- What the worktrees of one repository share
- The run graph
- Cleaning up

## A check runs every time?

1. `fastgate why api.unit`. Its `cache:` line names the cause, most often a file that the run itself writes.
2. Do what stands beside the message:

   | The `cache:` line says | Do this |
   |---|---|
   | commit `x` before relying on its boundaries | move the declaration from a private override to the shared boundary |
   | `x` appeared or changed during the command | write `x` to a temporary folder. When no test reads it, name it in `.gitignore` and `.fastignore` |
   | the ignored `x` was read and changed during the command (FG6038) | when these tests alone write it, name it in `writes` of the group. When it is a cache, name it in `.fastignore`. When a recipe makes it, name it in the recipe’s `writes`. If the check reads that output, make it wait for the recipe, for example with `recipes: [generate]`. Keep the file out of the check’s own `writes` |
   | files were written during the command and hold what they held before | `writes` in the group, when these tests alone write them. Else keep the other program away |
   | the check always runs, because `docker` has a state that no file shows | name its images in `container-images`. When the check only calls a fake `docker`, write `container-images: []` (§ Containers) |
   | it always runs, because `ssh` or `kubectl` has a state that no file shows | leave it |
   | this check chooses work from Git | an edit anywhere, staging a file or moving a ref ends the pass |
   | Git state changed | check for a new commit, tag or staged change, even if the files stayed the same |
   | the image `db:1` changed | check whether the tag now points to a different image ID |
   | the toolchain changed | compare the tools and variables selected in each checkout, including those set by mise. An older note can give this reason once before a more specific one appears |
   | asks for more than the local files and Git refs can show | a remote or a time range can change the answer even when all files match |
   | chooses its tests by an earlier run | run the whole suite to keep a pass |
   | the image `x` is not on this computer | pull or build it. When the check's own start of the container pulls it, the next run keeps a pass |
   | `docker` did not answer, or not in time | start Docker, or look why it is slow. In the run, FG4026 quotes what Docker said |
   | it was stopped before it ended, or its pass was not kept | nothing, when another check failed first or somebody stopped the run: this run makes the pass. Else the end of the line says why no pass is kept |
   | its last run that ended in this checkout noted: … | nothing that counts changed, and the last run kept no pass for the reason that follows. Look for that reason in this table |
   | the config changed during the run (`x`) | leave `x` alone while a run goes on. The next run keeps a pass |
   | a test passed only when it was tried again | repair the flaky test. A pass needs each test green on its first try |
   | it has no `reads` (a `custom`) | name what it opens in `reads`, or write `reads: []` |
   | it sets `reuse: false` | take that out, when files alone decide the result |
   | `changed: files: src/lib.rs and 2 more` | inspect that file first. The count covers the files that the check counts. Touching a file without changing its contents or executable bit does not add it to this list |
   | `changed: tools: bash (changed at …/bin/bash)` | the tool changed at the same path. A move shows the old and new paths. External paths are shortened. When only the group appears, fastgate could not verify an individual name |
   | no earlier run in this checkout, and the last one in `x` differs in … | run `fastgate why web.unit` for a check named `web.unit`. It names added or changed ignored inputs when the earlier checkout kept their names. Removed or protected files appear as counts |

3. Run the same once more. A pass must answer now.

A check that writes into a shared folder makes every check that reads the folder run again. So look at the others too, and correct the one that writes. Never put a file that a test reads into `.fastignore`.

## What a check counts

- **The files** of its boundary and of all boundaries in `uses`, at any distance, and its own `reads`, by their content. Of `looks` it counts only whether something is there. `02_config.md` § What counts for a pass, and `.fastignore` says what fastgate leaves out by itself.
- **Git selections.** When a command or one of its scripts chooses work with `git diff --name-only main`, `vitest --changed main`, `jest -o`, `nx affected` or `pre-commit`, the whole checkout counts, including untracked inputs. So do HEAD, the branch name, the index and all local refs, including tags, remote-tracking branches and the stash. Even `git add` without a file edit can end that pass. An explicit `reads` does not narrow the comparison. The user's Git settings and `.git/config` stay outside it.
- **What the build read,** for Rust, Go, C and C++: each file that the compiler or a build script opened, also outside the boundary.
- **The settings of its test tool,** also above the boundary: `conftest.py` and pytest's config, the configs of Vitest, Jest and Bun with the files they name, `Directory.Build.props`, `Directory.Build.targets`, `Directory.Packages.props`, `global.json`, `go.work`, `CMakeLists.txt`.
- **Files named by test tools.** pytest reports project modules and files with tests, including Markdown collected with `--doctest-glob=*.md`. Vitest and Jest report dependencies of the test files that ran. A later edit to a recorded file selects the group on that machine. The record combines workers and only adds inputs. A tracked file changed during the run prevents a pass. A new or rewritten untracked module can be output of the test itself and is left out of this record.
- **Keep cross-boundary imports declared.** For example, if `web` imports `shared/value.js`, add `uses: [shared]` to `web.yaml`. Older tools, computed imports, remote workers and an empty store can leave gaps. Name other data files with `reads`.
- **Local pytest plugins.** When pytest registers a project plugin through `pytest_plugins` or `-p`, fastgate learns the Python file. For example, if `pytest_plugins = ["shared.fixtures"]` loads a file outside the boundary, add `reads: [shared/fixtures.py]` to its test group. That makes the first run on another machine see the edit too. Name any extra files the plugin reads.
- **Its recipes and services:** what they read, their commands, `env` and `args`, and every file that a recipe made, or only those that the check's `reads` names. The values of `request` never count.
- **The settings that it uses,** by their value and not by their file. So a new `merge.into` or another boundary runs nothing again. `description`, `limit`, `case-limit`, `parallel` and `fail-fast` never count.
- A command can choose a script's folder when it runs, as in `sh "$(cat dir)/x.sh"`. In a test wrapper this makes the whole checkout count. A folder used only as an argument to `mkdir` or as a redirection does not. Use a literal path when the folder is fixed. Fastgate can also follow `"$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/x.sh"` beside the script and `"$(git rev-parse --show-toplevel)/scripts/x.sh"` from the checkout root. In a custom check that declares `reads`, include the file that selects the folder and every script it can pick.
- **The tools:** the version of the runner, of each program that a command names (including inside `sh -c` and scripts that it starts), and what a version manager such as mise picks. On Windows, fastgate also looks for the manager's `.exe` in its own `bin` and `libexec` folders. A file, folder or script that a command names counts by its content. A data file that Git ignores doesn't count by its name in a command, because most such files are output: for `run: [grep, -q, ok, made/word]` write `reads: [made/word]` too.
- **The packages:** `node_modules`, `vendor` and a Python environment by the record of the package manager. In a Python package's `file://` URL, fastgate replaces the checkout path with the same marker in every worktree, including on Windows.
- For editable Python installs, fastgate looks for the installed package name in `pyproject.toml`, `requirements.txt` and `setup.py`. If a script builds that name at runtime or the folder has a different name, list the library’s boundary in `uses`, for example `uses: [shared]`.
- **The search path.** The folders of `PATH` count in their order. These cost no pass: a folder that is missing or holds no file, a second name of a folder that stands earlier (such as `/bin` for `/usr/bin`), and a guard in an agent's own folder. The check gets the inherited folders except those the project removes with `checks.path.remove` (see `02_config.md`). A folder with any file in it counts, also when it only links to the same programs, because a Python environment is such a folder. So an empty folder that gets a program ends the pass in the next run. A known program such as `node` found in an agent's folder counts too. Keep project tools in their own folders, because a command that builds a program name at runtime can hide that lookup. The reason names the folders: `in PATH added /home/me/tools/bin`. When `why` names the variables set by a `wrap`, compare what it adds to `PATH` in each shell.
- **The variables** that the check sees (`02_config.md` § The variables that a check sees).
- **The files that count for every check,** such as lockfiles and tool pins: `02_config.md` § What counts for a pass, and `.fastignore`.

A lint, format or type check counts the files its tool may open. Most also count other file names because a new file can change which import resolves. A warning is a finding, so a check that always prints one keeps no pass.

For rustfmt, fastgate supplies the source files itself and turns off child traversal. A new note or an ignored build output can leave the format pass in place. A new Rust operand, a nearer rustfmt config, an edition change or a change behind a source link still counts. A linked source, extra declared inputs or an incomplete file list can require the wider check. Clippy counts all files of the packages it builds, so it may still run. The first format check after the change to this rule needs its own pass.

With `--delta`, a format check and a lint by Ruff or Oxlint look at the changed files alone. Such a pass counts the same files, and the names of the changed ones, so it answers the next run over the same changes and no other. A pass of the whole check answers it too.

Shared settings count by value before and after a commit. For example, after `fastgate init`, a second unchanged `fastgate run` can use the first pass. Adding a path to `reads` changes the key at once. A check that reads the YAML itself as an input still counts its contents. Commit changes to `.fastignore` before relying on them. Private overrides under `.fastgate/local/` that change a boundary can still prevent reuse.

## Files that a test reads and nobody named

fastgate can't know every file that a test opens. Three things help:

- On Linux it watches the files that Git ignores while a test runs. When a test opens one that nobody named, its content joins the pass, and FG2048 names it.
- `fastgate check --reads api.unit` lists every file that the group opens and that does not count, with the line to add. Run it for a group that opens files at run time.
- Where neither helps, `reuse: false` runs the group each time.

The watch looks at ignored files only. So name a file that Git tracks yourself: a doc in `reads`, because `paths` and `uses` don't count docs, and a file of another boundary in `reads` for one group, or that boundary in `uses`.

The watch sees that a file was opened, and not by which program. So while another group of the run waits for a recipe, the files of that recipe count only for the groups that name it, or whose own `paths` hold them. A group that opens such a file must name the recipe; `fastgate check --reads` runs each group alone and finds the ones that forgot it.

macOS and Windows can't watch. There fastgate relies on the config alone, and FG2052 says so once.

## Files that a run writes

A file that changes while a test runs keeps the pass from being stored, also when it ends as it began, because another program may have written it while a test read it.

- Best is a temporary folder.
- When the tests write a file of the project again on each run, name it: `writes: [api/snapshots/**]`. This promises that these tests alone write it. The file still counts by its content at the start.
- A new file that nobody named makes the next run start the group once more (FG6042). Name it in `writes`, or in `.fastignore` when no test reads it.
- In a run of several kinds, a test that changes a file of the project which another check reads — including an untracked or ignored file matched by a glob in `reads` when that reader was answered by a kept pass — ends the run with exit 3 (FG9013), because the checks saw two states. `writes` helps on the check that makes it. For a lint of that file nothing helps: write it before the run, and commit it.

## What is reused, and by whom

| Check | Reused |
|---|---|
| a group of tests, whole | yes |
| the packages of a Rust or Go group that a change does not reach | yes, one by one |
| the test programs of a C or C++ group (Linux) | yes, one by one on the run graph |
| lint, format and type check | yes |
| a `custom` | yes, when it has `reads` |
| a recipe | each block by itself (`21_recipes.md`) |
| a run with `--filter` or `--case` | yes, next section |

| To switch reuse off for | Use |
|---|---|
| one run | `--no-cache`, which also stores no pass |
| one group or `custom` | `reuse: false` |
| the whole project | `checks: { reuse: false }` |
| the single packages, but not whole groups | `reuse: whole` |

- fastgate looks for a pass before it starts a recipe or a service, so a reused group starts nothing.
- A run where everything is reused takes no share of the machine.
- A pass with a test that was tried again is never stored. Neither is one in which Linux ended a process for memory.
- A pass answers for 30 days at most.

In a run over a change (`--delta`), a Rust group runs only those of its packages that the change reaches through Cargo's graph. That holds for a group without `programs`, `only` and `except`, so keep `unit` of a workspace plain, and put special tests in a second group. With `features: [store/test-util]`, fastgate builds the declared packages together so their features stay the same. Only a change to `.rs` files that Cargo’s resolved graph can place narrows the tests. Cargo still builds the same libraries for doctests. When fastgate can stand in for rustdoc, it runs examples only in reached packages. The check log names each omitted suite and the case counts exclude it. If a package cannot be identified or the project sets its own rustdoc, fastgate asks Cargo for every declared doctest suite separately. Each package must then accept the configured features on its own. Cargo can reject `store/test-util` when asked for a different package. The whole group runs when the change holds a file that counts for it and says nothing of packages: a `Cargo.toml`, a data file, a changed or unverified recipe output, a service input, a line of its config, or a source that none of its packages is built from. When no package that the change reaches has a test, fastgate only builds them, and the group ends green with the line `no test reaches this change`. No pass is stored then, so run the group by itself when you want its tests. Go answers an unchanged package from its own saved result.

A Go test can call `os.Chmod` on a fixture without making unrelated packages run again. When a file keeps its size and modification time, fastgate compares its content. Replacing `testdata/input` with different bytes and restoring the old time retires the module’s saved results. The first run after the upgrade starts fresh. Worktrees share the module’s saved answers. Stopping a run leaves them usable when the inputs stay the same.

When a Rust group runs doctests, fastgate follows the file macros in its libraries and examples. It also follows reads inside strings supplied to macros that can generate documentation. Indented data in an ordinary string, or in a file that `include_str!` brings in, such as a script or a web page, gives no FG4022 unless it names a file macro. An unreadable example in a doc comment or doc attribute can still warn.

A doc attribute such as `#[doc = concat!("Needs ", stringify!($name))]` reads no file. A bare call such as `#[doc = guide!()]` does not widen the scan. fastgate looks for file reads in the local macro definition. An unknown call inside `#[doc = concat!("See ", guide!())]` can change the assembled example, so every file Git lists in the group's boundaries counts, even a README. Use `#[doc = include_str!("../guide.md")]` when the file is known.

A file macro such as `include_str!(concat!("../fixtures/", $name, ".json"))` counts every JSON file Git lists below `../fixtures/` relative to the source, including new files and subfolders. A path without a known folder or ending can still make the whole boundary count. Name any ignored inputs in `reads`.

On Linux, a simple CMake check such as `if(EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/.git")` can keep the same pass between the main checkout and a linked worktree, even though one has a directory and the other a file. Fastgate checks read access again. A missing file appearing or a link replacing a regular file ends that match. A `file(READ ...)` on the same path still counts the bytes. Compound conditions and programs that may also read the file keep the stricter check.

One rule holds for Rust and C test groups alike: a file that the build read — including inputs of build commands that generate compiled sources — counts through what is built from it (the crates built from it in Rust, and in C/C++ the linked programs, their libraries, and any uncompiled outputs of those commands), and every other file that the group counts, counts for all of its tests until `data-readers` says who reads it. On Linux, each standalone CMake/CTest test program keeps its own pass on the run graph, keyed by its binary bytes, the libraries the system loader finds for it, its working folder, paths named on its command line / environment / `REQUIRED_FILES`, non-built files that the group counts (less those `data-readers` gives only to other tests), its CTest definition and the target's non-file settings. Writing `reads: []` or leaving `reads` out produces the same program key. Ignored files opened during the run are stamped onto each stored program row by content, just like the group's own pass. To narrow non-built data files in Rust or C, add `data-readers` on the test group (`20_boundaries.md` § Files that a test reads).

## A run with `--filter` or `--case`

The pass of the whole group answers it, with the chosen tests counted, and so does an earlier green run of the same filter. **A reused answer proves nothing about a flaky test**, because no test ran. Add `--no-cache` each time you look for one (`07_flaky-and-slow.md`).

A red test ends every pass over the same files, that of the whole group and that of each filter.

## Checks that always run

`fastgate why` gives the reason. A check runs each time when:

- it is a `custom` without `reads`, or has `reuse: false`, or uses a service with `reuse: false`;
- a command, or a script that it starts, names `ssh`, `scp` or `kubectl`, or `docker`, `podman` or `nerdctl` without `container-images`;
- it picks its tests from an earlier run, such as `pytest --lf` or `--failed`;
- it asks a remote with `git fetch`, `git pull` or `git ls-remote`, or relies on time or the reflog, as in `git log --since=yesterday`;
- an installed package is a link to a folder outside the project, or `PYTHONPATH` or `NODE_PATH` names one;
- the checkout holds another Git repository that is no submodule. Name its path in `.fastignore`;
- a file that counts can't be read;
- more than 50,000 ignored files count. `fastgate why` names the folder. Look at what is there before you leave it out.

## Containers

A container that a service starts counts through the service: its commands and its `reads` (`18_resources.md`). For tests that start containers themselves, as Testcontainers does, name every image in `container-images: ["postgres:18", "redis:8"]`. The pass then ends when another image stands behind a name. Without it, a group whose command names Docker runs each time, and one that starts containers from its own code keeps a pass although the image changed.

Write it only when this holds:

- every run starts the containers fresh, or the tests make all the data that they read;
- the containers mount nothing from outside the project;
- the list is complete.

fastgate asks `docker image inspect`, for 5 seconds at most. It pulls nothing.

When **every** call uses a fake, write an empty list on that group or command. For example, this script defines a shell function in place of Podman.

```yaml
paths: [tests/**]
custom:
  wrapper:
    type: test
    run: [sh, tests/wrapper.sh]
    reads: [tests/**]
    container-images: []
```

For this check alone fastgate points `DOCKER_HOST`, `CONTAINER_HOST` and `CONTAINERD_ADDRESS` at a missing socket and clears `DOCKER_CONTEXT` and `CONTAINER_CONNECTION`. This overrides the shell even with `variables.keep`. If the config sets any of these variables, its setting wins and `why` explains why the check keeps no pass.

Local client commands such as `docker compose config` still work. The client paths, sizes and change times count for reuse. A Podman or other client that runs containers without a daemon can bypass this guard, as can a script that chooses another connection. Split real calls into another group, even if only one test makes them.

## A full run with nothing else to do

A check with `reuse: false` runs each time that a run has anything to do, and each time that you name it. A bare `fastgate run` or a `fastgate run --delta` in which everything else answers from its pass takes the green result of such a check too, for 24 hours after the run that made it. So a run on an unchanged tree ends at once, and says in one line which results it took and how old they are.

**It does not say that the check would pass now.** A service may have stopped, or the date may have changed. Before a release name all such checks in one `fastgate run`, or run `fastgate run --no-cache`.

Any change to a file, a commit, a red run or another fastgate makes it run again.

## What fastgate does not see

A reused pass can be wrong when one of these decides the result. Write `reuse: false`, or run with `--no-cache` after such a change:

- a service that runs elsewhere, the network, the date or the time;
- a file outside the checkout;
- a file that Git lists and that the group does not name, such as one of another boundary or a doc;
- the path of the checkout, such as its length or a space in it, because worktrees share passes;
- the time of a file;
- another branch (unless a command or script asks Git for it, such as `git branch`, `symbolic-ref`, `rev-parse --symbolic-full-name` or `--abbrev-ref`, `status --branch` or `-sb`, `name-rev`, `describe --all`, or `--format=%D`), and the settings in `.git/config`;
- a helper program that a Rust test starts from another crate’s build output. Name it in the group’s `reads`, for example `reads: [target/debug/helper]`. Keep other builds out of that folder while tests run, since replacing a program mid-run can change what the test executes;
- an installed package that a person edited by hand, including one in the `.tox` or `.nox` cache. If a check depends on such edits, name the files it reads, for example `reads: [.tox/py/pkg.py, .nox/py/pkg.py]`;
- an image behind a tag, when a service starts it. Pin the tag (`18_resources.md` § Docker and Compose).

On Windows, if you edit an ignored file in place without changing its size, keep the new write time or run `fastgate run --no-cache` to avoid reusing a stale pass.

## How fastgate checks itself

When a CMake edit rebuilds one program, fastgate can recheck several other CTest programs together. Each matching program still has a one-in-a-hundred chance. Programs with similar past durations share a draw up to the available threads and memory. Tests with a lock, extra slots or no timing keep separate draws. A single run can therefore check several slow programs. CTest still controls how they run.

In about one run in a hundred it runs one reused check again and compares. When the two differ, it deletes every stored pass of the check, and after a second time within 30 days the check reuses nothing for 30 days. To compare a result yourself, run `fastgate run api.unit --no-cache`. It runs fresh and saves no pass.

| Code | What happened | Do |
|---|---|---|
| FG6036 | a file of a reused check changed while the others ran. The run started the check once at the end; with exit 3 it could not | nothing, or name the file in `.fastignore` when no test reads it. After exit 3 run again |
| FG6037 | a fresh run gave another result than the pass | trust the fresh one. Correct the flaky test, or find the cause under § What fastgate does not see |
| FG6038 | an ignored file changed while a test could read it | § Files that a run writes |
| FG2048 | a test opened an ignored file that nobody named | name it in `reads` when tests need it. When it is a cache, name its folder in `.fastignore` |
| FG2051 | some ignored files could not be watched | if the watch failed, hit the kernel quota or lost events, the check runs again. When the event queue overflowed, root can raise `fs.inotify.max_queued_events`. A folder warning alone still allows reuse. Name ignored inputs in `reads`, for example `reads: [dist/schema.json]` |

## Cargo's blind spots

The Cargo query that picks packages for a change runs without the group’s `env` and `wrap`. If these change the dependency graph, run the whole group by name, for example `fastgate run api.unit`.

Cargo decides by file times whether a crate is fresh. fastgate compares the contents too. These stay hidden from both:

- a file that a build script reads without a `cargo::rerun-if-changed` line, and a variable without `cargo::rerun-if-env-changed`. Add the line;
- a file that a proc macro reads without telling the compiler;
- a vendored package that a person edited by hand. Use a `[patch]` path instead.

`reads` alone does not repair the first two: an edit to a named file starts the tests again, but on what Cargo built before.

After an edit to a C header outside a Go package's folder, run with `--no-cache`.

## What the worktrees of one repository share

On Linux, a Rust build script can ask Cargo to watch `.git` and the checkout's own `HEAD`. For example, a script that embeds only the commit ID can give the same result on two branches at that commit. Run `fastgate run` in the main checkout or a named branch and then in a second, linked worktree at the same commit. A warm lane can reuse the first pass even when Git uses a common directory or a packed branch ref. A cold lane that needs outside packages builds normally. When all other inputs match, fastgate can ask Cargo in the shared build lane to run the scripts there before it reuses the whole test pass. Cargo may keep scripts already fresh in that checkout.

The script directives and every generated file must match. Only verified links from the checkout to Git’s directories and watches leading to the same commit may differ. Other Git files and directory watches keep their ordinary checks. A branch name or a checkout path embedded in output still counts. A missing proof, an unsupported checkout layout or a script failure leaves the normal build in charge. Keep declaring every file and variable a script reads.

All worktrees of one repository are one project. Two clones are two, also with the same `id`: then they share the queue's turns and what earlier runs needed, but no pass.

| Shared | Not shared |
|---|---|
| passes, for the same files, tools and variables | a pass whose build read a file outside the worktree |
| what a run needs: memory, threads, time | the kept result of a check with `reuse: false` |
| Rust build folders, which worktrees take in turn; compiled C and C++ files; Go's build cache | a CMake build folder |
| services, when they want the same (`18_resources.md` § Who shares a service) | what a recipe made: each worktree makes its own files |
| | `.fastgate/local/` |

## The run graph

The run graph records what each check read and proved in `run-graphs/` in fastgate's home. Worktrees share it. Only a verified green answers a check. If a file has changed, the graph is missing or another run is still testing the same inputs, the check runs.

When upgrading, delete the entire `run-graph: off` or `run-graph: beside` line in the home file. Remove `FASTGATE_RUN_GRAPH` and `--set run-graph=off` too. The old value `decide` gives a warning. Results from before the upgrade need a fresh check. Use `fastgate run --no-cache` for a fresh run. Do not share the home with 0.9.1 or earlier.

## Cleaning up

fastgate cleans up by itself, once a day after an answer: unused graphs, logs and reports, build folders in its home that nobody used, old Rust build files, and the test databases that an older fastgate left running in Docker.

- `fastgate cache status` lists what each project stores. `fastgate cache prune` shows what a cleanup by hand would remove, and `--apply` does it. `--project <id>` limits both.
- `fastgate projects` lists the projects, with what goes at the next cleanup. `fastgate projects remove` takes a whole one out (`03_commands.md`).
- The settings stand under `retention` in `~/.fastgate/fastgate.yaml`, for all projects. Ask the user before you change them:
  - `max-pass-bytes`: the limit on result files for manual pruning. Graphs follow `cache-days` independently.
  - `cache-days` (`30`, 1 to 30): what a later run makes again, when nobody used it so long;
  - `history-days` (`90`, 7 to 365): runs and their failures, which `fastgate analyze` and the live view read;
  - `checkout-builds: 40GiB` sets a soft limit on each checkout build folder, including plain Cargo builds. Raise it when switching features costs too many rebuilds. Use `0` or `never` to turn off size checks and trimming.
  - `old-builds-after-days` (`2`) and `old-builds-keep` (`8`): incremental copies in checkout and lint folders. Set the days to `0` to turn off age-based cleanup, including shared lanes. On Linux and macOS the daily cleanup and `fastgate cache prune --apply` also remove marked Rust helper folders under `fastgate-bins` after seven days without a build that uses them.
  - On Linux a shared Rust lane keeps a Cargo unit until five later building days pass without a successful build naming it. Only a day when a successful build compiled code counts. Cargo finding a unit fresh keeps it, too. For example, if you build on Friday and Monday, the weekend does not age Friday's files. A pass hit adds no record. The newest incremental copies stay according to how many units of their crate remain. Returning to an old compiler or feature set may need another build. `fastgate cache status` shows the space. A manual prune can remove a whole lane.
- On Linux and macOS, a Rust run checks for growth after its answer at most every 15 minutes when `checkout-builds` is on, skipping unchanged folders and walking without holding Cargo's locks. Above the limit, fastgate aims for 80% of it. It keeps third-party crates, builds named in the last day and the newest copy of each workspace target, kind and profile. Only complete compile units in the new Cargo layout can go. Busy or network folders stay. If that leaves too much, `cargo clean --workspace` removes even the newest workspace builds. On macOS `fastgate cache prune --apply` cleans builds and skips saved results and traces.
- When a disk is below `reserve.disk-floor`, the run that would be refused cleans up first: what nobody needs, then one build folder in the home after the other, the one unused longest first, until the disk has room. Folders of an older fastgate go too. A build that a run uses stays. If that is not enough, the run stops with FG8041.
- While the home's disk is below the floor, `fastgate cache prune` also takes each build folder of an older fastgate that no program uses. Otherwise such a folder goes by its age.
