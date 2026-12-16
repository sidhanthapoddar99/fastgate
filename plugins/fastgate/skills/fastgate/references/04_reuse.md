# When a pass is reused, and when a target runs again

fastgate stores each pass with everything that can decide it. While none of that changes, the target answers from the stored pass, in any worktree of the repository. The output then says `reused from the last pass, nothing ran`. This is on by default and needs no setting.

## Contents

- A target runs every time?
- What is reused
- What counts as a change
- The reads table (`.fastgate/reads.toml`)
- Targets that always run
- Typecheck units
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
| a single test file or test case inside a target that runs | no, every test of a target that runs runs |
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

## What counts as a change

By default (`cache-inputs = "auto"`) the whole checkout counts, also what lies above the project's own folder. An edit to any of it makes the target run. When you undo the edit, the old pass holds again. A Rust target counts less once the project has a reads table: § The reads table.

**Files in Git.** Every file that Git tracks or would add counts by its content. A new untracked file counts too, unless Git ignores it.

One file does not count: the file that this command's own output goes to, as in `fastgate run > out.txt`. That holds only when Git does not track the file and it is empty when the run starts. A file that already holds text and that `>>` adds to counts. The file of `| tee out.txt` counts too, because fastgate cannot see who writes it. Put such files outside the project or in `.gitignore`.

**Files that Git ignores.**

- A folder of up to 5,000 files and 256 MiB counts by content. A larger one counts by path, size and time.
- Reports and state that tools keep for themselves do not count: `coverage`, `test-results`, `.cache`, `__pycache__`, `.pytest_cache`, `.turbo`, `.gradle`, `.idea` and `*.log`. A link counts whatever its name, by where it leads. In Cargo's `target`, only the programs count.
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
| files outside its packages that no Rust test reads | a reads table, § The reads table |
| a file or folder name that tests or editors write, and that Git does not track | `[cache] exclude = ["report.xml"]` |
| a folder that no check reads, but that lint or typecheck cannot read or that changes while they check, such as a database volume | `[cache] exclude = ["pgdata"]`. Their scan for edits during the check then leaves it out too, unless Git tracks something in it |
| credential files | `[cache] exclude = [".env"]` |

fastgate never opens a `.env` file. A tracked, unchanged one counts by Git's ID of its content. Any other one counts by path, size and time, so another worktree runs the target again until `exclude` names it.

## The reads table (`.fastgate/reads.toml`)

By default every file of the checkout counts, so a Rust target runs again after an edit that none of its tests can see, such as a page in `docs/`. A reads table says what the tests read beyond their own package's folder. While it has a `[rust]` section, an edit counts for a Rust target only when it is to:

- a file of a package that the target tests, or of a local package they depend on, inside the workspace or outside it, or brought in by `[patch]`;
- a file that the compiler read for a program of the target, such as one that `include_str!` names in code, or that a build script names with `rerun-if-changed`;
- a file that the table or the target's own `reads` names;
- a file that Git ignores, wherever the target can see one without a table, such as a path that `include-ignored` names;
- Cargo's files: the workspace's `Cargo.toml` and `Cargo.lock`, its `.cargo/config.toml` files, the toolchain file, and the table itself.

Every other file counts by its name alone, so adding, removing or renaming one still runs the target. An edit to `README.md`, a page in `docs/` or a web app's code keeps the pass, and the target answers at once.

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
- A program whose reads nobody can list gets `reads = ["**"]`. Then every file counts again for every Rust target.
- A package whose build can read files that no tool names needs an entry of its own, even `"gen" = []`: one with a build script or a proc macro, a local one outside the workspace too. The entry promises everything the package reads outside its folder. Until it has one, the table narrows no target that builds the package, and `fastgate check` names it.
- The table narrows nothing for a target that runs doctests, and no entry changes that: rustdoc builds the crate and each example as programs of their own and records no file that they read. With a table or without one, fastgate reads every Rust source in the folder of each local library of such a target for the files they name in `include!`, `include_str!` or `include_bytes!`, by a plain path such as `#[doc = include_str!("../README.md")]` or from the package's folder such as `concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/guide.md")`, and counts those by content in every key, also when Git ignores them, inside the package too. A fixed file that the build script writes below `OUT_DIR`, such as `concat!(env!("OUT_DIR"), "/gen.rs")`, keeps the pass, because the build script and its inputs stand for it. When fastgate cannot be sure it saw every such file, the target keeps no pass: a link, or a Git, build or package folder, among those sources; a module that `#[path]` places, or a file that `include!` brings in, outside them; any other path that a macro makes, one that climbs out of `OUT_DIR` too; a file macro named in doc text, in a string or under another name; a macro called through a macro's argument, such as `$read!`, which can be a file macro reading a path the call does not show; a text brought in by `include_str!` that names one; a package outside the checkout. A file that a test reads at run time counts as any test's read does: name one that Git ignores in `include-ignored`. A target with `lib = true` or `bins`, and no doctests, narrows as usual.
- A macro from a registry crate that reads files while it compiles, such as `include_dir!`, `rust-embed`, sqlx's offline data or askama's templates, does so where fastgate cannot see. Name those files in the entry of the package that uses the macro.
- The table narrows nothing for a target while a link leads to a folder and sits in one of the target's packages, leads into one or holds one, whether Git tracks it or ignores it, and whatever its name, also one such as `.cache`. Every file counts then, as without a table, and so does the link's text, so a link that leads elsewhere runs the target. A target keeps no pass while a `looks` path is a link or lies behind one, because what the link leads to can change while the link stays.
- Where the table narrows nothing, what it names still counts, also a file that Git ignores, and so do its `looks`. Only `"**"` adds nothing, because it would count every ignored file, a build folder among them.
- These targets keep counting every file: one with `wrap`, `needs` or `database`. A target with `cache-inputs = "declared"` keeps its own rule.
- A table that cannot be read changes nothing: every file counts, as without one, and `fastgate check` says why.

### Go targets

A `[go]` section narrows a Go target the same way, under the same conditions: `cache-inputs = "auto"`, and no `wrap` or `needs`. While the table has a `[go]` section, an edit counts for a Go target only when it is to:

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

Every other file counts by its name alone, as for Rust. A module from the module cache counts by its version.

```toml
# .fastgate/reads.toml
[go]
"example.com/app/store" = ["testdata/**", "migrations/**"]
"*" = { looks = [".git"] }
```

- An entry names a package by its import path, as `go list` prints it, or `"*"` for every package. Name a test file's package, such as `store_test`, by the package it tests, `example.com/app/store`. A folder, such as `"store"`, names nothing: `fastgate check` says which import path the folder holds.
- A package's folder counts with everything below it, also the folders of other packages and of none. So a package in the module's top folder makes every file of the module count, and the table narrows nothing for a target that builds it.
- A test runs in its package's folder. A file it opens outside that folder, such as `../../testdata/golden.json`, needs a glob in the table. So does every file that a program the test starts reads, such as `go run ../cmd/tool` or `exec.Command("./scripts/seed.sh")`.
- A target whose tests are built from C, SWIG or unverified assembly code keeps no pass, and no entry changes that. Go's build cache does not see a header that such code includes from outside its package's folder, such as through `#cgo CFLAGS: -I${SRCDIR}/../include`, so after an edit to one Go can build with the old header, and neither Go nor a table can say when the build is fresh. That holds for a package of the person's own with cgo, SWIG or assembly (`.s`) files, for a released or vendored one, and for C code of Go's own, such as `os/user` or `runtime/cgo`, while a `CGO_*FLAGS` setting differs from Go's default, `CPATH`, `C_INCLUDE_PATH`, `CPLUS_INCLUDE_PATH` or `OBJC_INCLUDE_PATH` is set, or `CC` or `CXX` holds arguments, such as `cc -Iinclude` or `ccache gcc`, or names a program of the checkout. Go's own C code with Go's defaults keeps the pass.
- `GOFLAGS` with `-toolexec` or `-exec` starts a program that can read any file, so the table narrows nothing for the target, and no entry changes that. Nor does it with any flag beside these, which name no file: `-a`, `-asan`, `-bench`, `-benchmem`, `-benchtime`, `-buildvcs=false` or `auto`, `-count`, `-cover`, `-covermode`, `-cpu`, `-failfast`, `-fullpath`, `-json`, `-mod`, `-modcacherw`, `-msan`, `-n`, `-p`, `-parallel`, `-pgo`, `-race`, `-run`, `-short`, `-shuffle`, `-skip`, `-tags`, `-timeout`, `-trimpath`, `-v`, `-vet`, `-work` and `-x`. A flag such as `-gcflags`, `-ldflags`, `-asmflags` or `-coverpkg` can name files that no tool reports.
- A target keeps no pass while `GOFLAGS` asks Go to stamp the tests with the Git state, with `-buildvcs` or `-buildvcs=true`, because a commit or an edit anywhere changes what the tests see.
- An assembly-only dependency can qualify when Go reports an unreplaced module with the full checksum in go.sum and the package lives at its expected path in Go’s module cache. Fastgate counts its assembly sources and requires plain includes of Go’s built-in headers or the generated go_asm.h. An unknown directive, a shadow header or custom assembler flags prevent reuse.
- A target that builds C or unverified assembly code runs every time, but after an edit to a header outside the package's folder Go may still build with the old one, so a run that passes does not show that the new header builds. `--no-cache` compiles the person's own and released packages with C or assembly again, but not Go's own, such as `os/user` under a `CC` with `-I`.

### A CMake configure

CMake configures again when a file its configure read has changed. Its trace names the files that the project's own commands read, but not those a program read that the configure started in the checkout, such as `execute_process(COMMAND python3 scripts/generate.py)`. Such a program could read any file there, so every edit anywhere in the checkout configures again. The `"(configure)"` entry of a `[cmake]` section says what those programs read:

```toml
# .fastgate/reads.toml
[cmake]
"(configure)" = { reads = ["scripts/**", "include/config.h"], looks = ["framework/.git"] }
```

- Only an edit to a file the `reads` globs name, or something coming or going at a `looks` path, then configures again, beside the files CMake's own commands read, which always count. Such a configure starts from an empty CMake cache, because the program may have set a cached value from what it read.
- The entry speaks for every configure of the project. Adding, changing or removing it configures again once, with an empty cache.
- A link inside the checkout where a `reads` glob reaches, to a file or to a folder, or a `looks` path through a link, makes every file count, because fastgate records the link, not what it leads to.
- A `reads` glob may not name `.git`: fastgate never counts the files there, so `fastgate check` stops on it. Put `.git` or a path inside it in `looks` to count whether it is there.
- Without the entry, or with a table that cannot be read, every file counts, as before. `reads = ["**"]` says the same in the table.

### A CMake test program

On Linux, a CTest test whose program the build made can keep its own pass, so after an edit only the tests whose programs changed run, and the target's pass rests on the kept ones. It needs an entry in the `[cmake]` section named like the program's file, or `"*"` for every program, because CTest does not say what a test reads beyond its command:

```toml
# .fastgate/reads.toml
[cmake]
"*" = []
test_suite_x509 = ["tests/data_files/**"]
```

- The test keeps its pass while each of these holds: the program's bytes; each library the system's loader finds for it, asked of the loader with `--list` in the test's working folder under its variables; everything in its working folder, by content, but for CMake's own files and the other tests' programs; each file and folder that its command, the value after a flag's `=`, a part of an `ENVIRONMENT` value or `REQUIRED_FILES` names, inside the checkout or outside it, or that nothing is there; the files that every entry for it names, with the names of every file in the checkout; its command and properties; CMake's version; the target's settings. Paths count from the build folder and the checkout, also through the link a shared build reaches the checkout by, so worktrees share the passes.
- The entry is a promise for what none of these shows: a file the test opens outside its working folder by a name of its own, a program it starts, a library it loads by name with `dlopen`, and what those read. List those files in the entry. `fastgate check` names the programs whose command and variables named no file in the last run, because their passes rest on the entry alone.
- A test keeps a pass only from a first attempt that passed within its budget while its key held from before the run to after it, so a test that writes into another's working folder while that one runs keeps it from storing a pass. A run in which any test ran a second time stores none, because the files the first call left are removed before that attempt. When a test that passed keeps no pass because its key changed while it ran, the target's log says which parts changed and names the files of each working folder that came, went or changed, so the test that writes there can be found. A run that checks the target's own kept pass runs every test.
- Every other test runs as before, because fastgate cannot be sure of its key: one with no entry; one whose name another test shares; one whose library the loader finds by a path that is not whole, such as a relative `RPATH`; a named path that is not there and climbs with `..`; a named file that cannot be read, or a folder of more than 200,000 files; a fixture's setup, cleanup or user; one with `DEPENDS`, or that another test runs after; one whose program the loader does not start, such as a script, or that a link outside the build and the checkout holds, or that runs in a folder outside them; one with `ENVIRONMENT_MODIFICATION`; and every test on macOS and Windows.
- In about one run in a hundred a kept pass runs again; one that no longer holds is dropped (FG6037). `--no-cache` runs every test.

The table is a promise, like `cache-inputs = "declared"`: a file that a test reads and the table leaves out can change, and the target keeps its pass. Find the readers as `02_config.md` § Which packages a changed data file runs says. fastgate checks the promise three ways:

- `fastgate check` stops with FG4016 on an entry that names a package or a program that no Rust target's workspace has, or a glob that matches no file: none that Git tracks and none on disk, so a glob over build output that Git ignores and a test reads passes once the build has written it. A glob into a Git submodule is not judged, because the checkout's index lists none of the submodule's files. It warns with FG4016 about each package that needs an entry of its own and has none, and about Rust targets that run doctests, which it never narrows.
- For `[go]`, `fastgate check` stops with FG4016 on an entry that names a package that no Go target's tests are built from; when the entry names a folder, the message gives the import path it holds. It warns about each local package with cgo, SWIG or assembly, because a target built from it keeps no pass. When `go list` cannot list the packages without a download, it warns and checks no `[go]` entry.
- In about one run in a hundred, fastgate runs a reused target again and compares (FG6037).
- `--no-cache` runs everything.

### pytest, Bun, Vitest and Jest

For native test targets, use the target names from `fastgate.toml`. The example covers the pytest target `api` and the Bun, Vitest or Jest target `ui`.

```toml
# .fastgate/reads.toml
[python]
api = ["contracts/**"]

[web]
ui = { reads = ["fixtures/**"], looks = ["optional"] }
```

An entry promises that the suite, including its dependencies and installed plugins, reads only ordinary static imports and the files you declare. Include any other input, even one read by a library. A missing read can leave a wrong pass. Use `[]` only when there are no other reads. Leave out the entry or write `["**"]` if you cannot make the promise. An entry named `"*"` makes the same promise for **every** target of that language. Its reads and looks add to a named entry's. Run `fastgate check` to catch a wrong target or a glob matching no tracked file. It cannot tell whether the list is complete.

The import scan can add files to that list. It counts default test names across the checkout, their imports, possible matches for ambiguous names, package settings and lockfiles. An edit to an existing unrelated source file or document can then leave the whole pass in place. File names still count everywhere. Git-ignored files keep their usual checks.

Narrowing applies to a small subset of suites using default discovery at the checkout root and `cache-inputs = "auto"`. The scan accepts plain local Python imports, simple definitions, assignments and assertions without calls. For web tests it accepts static imports, simple constants and basic test and expectation calls. Other syntax, even in an unrelated source, keeps every file counting.

The whole checkout also counts with a wrapper, prerequisite step, launcher, custom arguments or test paths, another working directory, runtime environment overrides, links, ignored sources, incomplete input or a setup file. The scan checks parent directories for settings that can change discovery. A Python environment with a path hook or a `pytest11` plugin, including pytest-xdist, keeps every file counting. No test is skipped individually.

## Targets that always run

`fastgate why <target>` gives the reason. A target runs each time when:

- its command, or a script it starts, names `kubectl`, `ssh` or `scp`;
- its command, or a script it starts, names `docker`, `podman` or `nerdctl`, and the target has no `container-images` (§ Containers);
- its command chooses its own tests, such as `--lf`, `--changed`, `jest -o` or a script with `git diff --name-only`;
- its command, wrapper, step or script names `fastgate db`, `wrap-db` or the variable of a database session. A Rust target with `database` keeps its pass instead;
- it has a `case-wrap`, or an `[external]` tree feeds it;
- it runs through `conda`, `mamba` or `hatch`, whose environment fastgate cannot find. Name its Python instead;
- `PYTHONPATH` or `NODE_PATH` names a folder outside the checkout and the system's own folders;
- a Go module comes from a folder outside the checkout, or `GOFLAGS` has `-modfile`, `-overlay` or `-buildvcs=true`;
- a Rust target's Cargo settings or variables name a program by its bare name, such as `RUSTC_WRAPPER=sccache`, while `PATH` has a relative entry, such as `bin`, `.` or an empty one, because Cargo starts that program from more than one folder. A wrapper found that way also makes every run compile the checkout's own crates again. Give the program's whole path, or make the entry absolute;
- an installed package is a link to a folder outside the checkout, or a Python environment reads code from outside, as an editable install does;
- the checkout holds another Git repository that is no submodule. Let Git ignore it, or name it in `exclude`;
- a file that counts cannot be read, or is a link to a folder outside the checkout;
- the ignored folders hold more than 50,000 entries, or take too long to look through. The reason names the largest one and the line that leaves it out.

## Containers

A database in Docker gives the same result each time when it starts empty from the same image. fastgate cannot tell from a script whether that is so. You say it, by naming the images:

```toml
[step.stack]
command = ["docker", "compose", "--file", "compose.test.yaml", "up", "--detach", "--wait"]

[target.api]
runner = "pytest"
needs = ["stack"]
container-images = ["postgres:17", "redis:8"]
```

Start the containers in a step, as here. A step runs from the project's folder, once per run, before the first target that needs it. It passes only when its command exits 0 and every process it started has ended, so the services must run outside it, as containers do. fastgate stops nothing that a step started, so make the command safe to run again, as `up --detach --wait` is. Do not start them in `wrap`, because `wrap` runs around each process of the target, and pytest starts one for each group of files.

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

- In about one run in a hundred, fastgate runs one reused target again and compares the two results. On a difference it deletes every stored pass of the target. After a second difference within 30 days, the target reuses nothing for 30 days.
- A target that fails loses its pass for the same files, also under `--no-cache`, `--filter` or `--case`.
- `fastgate run --cache-shadow` runs every target fresh and reuses nothing. Each target's JSON row then has a `shadow` record. `eligible_ms` is the time that reuse would have saved. `agreement` says whether the fresh run proved the same pass, and `disagreed` means that fastgate missed a change. Use it before you trust reuse on a new project.

## Runs over a change: Rust and Go packages

`gate` and `run --changed` run only the packages of a Rust target that an edit reaches, from Cargo's own graph. That holds for a target that sets none of `packages`, `features`, `lib`, `bins`, `tests`, `test`, `doc = true`, `filter`, `cwd`, `env`, `wrap` and `needs`, because fastgate then keeps the exact selection the config gives. A target that sets one runs all its packages on every change. So keep those keys off the target that covers a whole workspace, and put them on smaller targets that name their `packages`. Such a pass answers only those packages, never a whole run. `[cache] reuse = "whole"` stores no such pass.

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
- the files behind a link to a folder inside a package, and the text of a link to a folder that Git ignores, whatever its name.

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
| CMake builds | Each checkout and each set of options has its own folder at `cache/<project>/cmake` in the home, so a new worktree builds once. It takes every C and C++ object that another worktree of the project already compiled from fastgate's store, at `cache/<project>/cmake/compiled` |
| `fastgate status` and `fastgate last` | They show this worktree's runs only |
| `fastgate.local.toml` | It holds one person's settings for one checkout, and Git ignores it |

## Cleaning up

- `fastgate cache status` lists what each project stores, with its build folders.
- `fastgate cache prune` shows what can go, and `fastgate cache prune --apply` removes it. Passes go only then, oldest first, above `[retention] max-pass-bytes` in the global `fastgate.toml` (default 512 MiB per project).
- A prune also removes every shared Rust build folder that no run holds, so the next run fills a new one.
- fastgate removes a shared Rust build folder, a CMake build folder or a project's shared C and C++ objects by itself after 30 days without a run.
- Cargo never removes the old builds in a `target/incremental` folder, and they can reach tens of GB. After a run of a Rust target has given its answer, at most once a day, fastgate removes there what no build wrote for two days. It keeps the newest eight builds of each crate, waits for no running build and takes about two seconds at most. It does so in the checkout's own `target/` and in the shared build folders, on Linux only.
- `fastgate cache status` shows the size of those builds and how much is old. In a checkout that only plain Cargo builds, run `fastgate cache prune --apply` to remove the old ones. `[retention] clean-old-builds = false` in the global `fastgate.toml` turns the daily cleanup off.
