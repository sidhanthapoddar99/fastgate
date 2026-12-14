# Cache and run retention

An unchanged project answers from its last pass, and any edit runs the tests it can
reach again. That holds for every whole test target of every runner, with nothing to
write. The output says "reused from the last pass", and `--no-cache` runs fresh.

A `tsc`, `mypy` or `ty` unit is answered from its last pass too, in `gate` and in
`typecheck` (§ Typecheck units). Every other lint, format and typecheck unit always
runs.

`cache-inputs = "never"` makes one target or unit run every time. `[cache] reuse = false`
does that for the whole project, as `--no-cache` does for one run, and `--cache`
does not override it.

`gate` and `run --changed` run only the packages of a Rust target that an edit
reaches, when the target names no `packages`. A pass of the whole target answers such
a run first. Without one, a pass of exactly those packages does, so the same edit a
second time starts nothing. That pass rests on the files of the whole target, never
answers a whole run or other packages, and `fastgate why <target>` names the packages
it is for. `[cache] reuse = "whole"` keeps no such pass.

A Go package whose tests can start programs runs again each time, because Go does not see
what such a program reads. In a run over a change (`--changed`) it rests when Go has its
result and all of this holds:

- the change holds only `.go` files, none of them below a `testdata` folder. A change
  with any other file, or with an untracked one that `ignore-untracked` leaves out, runs
  the package;
- none of the code that its tests are built from has a string that names a tool that can
  build Go source (`"go"`, `"gofmt"`, `"make"`, `"sh"`, `"bash"` or a command such as
  `"go build ./x"`), or a path outside the module;
- no Go target, and no target with parts, has a step in `needs`.

The target's log names the packages that rested, and the target's note counts them. Such a
run says whether the change broke something. It does not say that every file is right, so
it stores no pass of the whole target. A plain `fastgate run` runs those packages.

About one run in a hundred checks reuse itself: it starts one of the targets that
match and compares the two. When the fresh run gives another result, that result
counts, FG6037 says so, and every stored pass of the target is deleted. After a
second time within 30 days the target reuses nothing for 30 days.

A target that fails, or whose process crashes, loses the pass it has for the same
files, also under `--no-cache`, `--filter` or `--case`, and also when another run
stored that pass meanwhile. Its passes for other files stay.

A run whose targets partly ran looks at the answered ones once more at its end. When
the files of one changed meanwhile, the run ends with exit 3 and FG6036, which names
the first file or folder that changed. Run again: the passes of that target are
deleted, so the next run runs it fresh. When each run writes such a file, the target
keeps no pass from then on and runs each time, until `[cache] exclude` names the
file or its folder. Exclude only what no test reads.

A target whose own tests write such a file keeps no pass either, until two runs in a
row leave the file as they found it:

- a file that ends as it was, tracked or ignored, such as a fixture that a test
  restores or a `dist` folder that a test builds again. One run keeps no pass, because
  a person may have undone an edit. When the next run writes there too, its pass is
  kept;
- an ignored file that ends otherwise each time, such as a database that grows. From
  the second run on FG6038 names it, and the name that `[cache] exclude` takes.

## Nothing declared (`cache-inputs = "auto"`, the default)

The key holds the whole checkout, also what lies above the project's own folder:

- every file that Git tracks or would add, by its content. An untracked file that
  Git does not ignore counts, so a new one makes the target run. Only the file that
  this command's own output goes to, as in `fastgate run > out.txt`, does not count.
  The file of `| tee out.txt`, which fastgate cannot see, and one that `>>` adds to do
  count, so put those outside the project or in `.gitignore`;
- every folder and file that Git ignores, by content, whatever its name. Reports and
  state that tools keep for themselves do not count, such as `coverage`,
  `test-results`, `.cache`, `__pycache__`, `.pytest_cache`, `.turbo`, `.gradle`,
  `.idea` and `*.log`. In Cargo's `target` only the programs count;
- each folder that is empty or holds only files that do not count. A test that writes
  into `out/` fails in a worktree without it, so a worktree that lacks the folder runs
  its targets once for itself;
- the installed packages (`node_modules`, `vendor`, a Python environment) by the
  package manager's own record of them, and code that a tool generated into a dot
  folder of `node_modules` by its content. That includes a `node_modules` above the
  checkout, and the environment or the system Python that a command's programs run
  from, wherever it lies;
- for a Rust or Go target, of what Git ignores only what lies inside its own
  packages, and for Go also each file that its packages are built from and the version
  of each other module. Other ignored folders and files are not watched, such as a
  `web/dist` that a Rust server serves, and `fastgate why <target>` names them. Name
  one in `reads` or `include-ignored` when a test reads it;
- the state of Git, when a script of the command, a step or a wrapper mentions `git`.
  Such a target runs again after each commit;
- the settings in the home of `git`, `go`, `cargo` and `npm` (for `pnpm`, `yarn` and
  `bun` too), when the command mentions the program. They count by size and time and
  are never opened;
- for pytest, its settings file and the `conftest.py` files above the checkout, when
  the checkout has no settings of its own;
- for CMake, each file that a compiler or CMake itself read, also outside the checkout;
- the programs, versions, variables and settings that `03_commands.md` lists.

So an edit to any file makes every such target run. An edit that is undone brings
the old pass back, and so does the same content in another worktree.

| To take out of every key | Write |
|---|---|
| files that no test reads, such as docs | an `ignore` rule. A target that names one in `reads` still counts it |
| a file or folder name that tests or editors write, and that Git does not track | `[cache] exclude = ["report.xml"]` |
| credential files | `[cache] exclude = [".env"]` |

A `.env` file is never opened. One that Git tracks and that is unchanged counts by
Git's ID of its content. Any other one counts by path, size and time, so another
worktree does not match until `exclude` takes the name out.

A run stores its pass only when nothing in the key changed meanwhile, also not an
edit that was undone. `fastgate why` names the file. When the run itself writes it,
name its folder in `[cache] exclude`, or in the `outputs` of the step that writes it.
Until then a test that writes into an ignored folder on every run stores nothing.

A target runs fresh, with the reason in `cache.why`, when:

- the checkout holds another Git repository that is no submodule, and neither Git
  ignores it nor `exclude` names it;
- a file of the key cannot be read, or is a link to a folder outside the checkout;
- the ignored folders hold more than 50,000 entries, or cannot be looked through in
  time. The reason names the largest one and the line that leaves it out;
- an installed package is a link to a folder outside the checkout, or a Python
  environment reads code from outside, as an editable install does;
- its command, or a script it starts, names `docker`, `podman`, `kubectl` or `ssh`,
  or chooses its own tests, such as `--lf`, `--changed`, `jest -o` or a script with
  `git diff --name-only`;
- `PYTHONPATH` or `NODE_PATH` names a folder outside the checkout and the system's own
  folders;
- it runs through `conda`, `mamba` or `hatch`, whose environment fastgate cannot
  find. Name its Python instead;
- a Go module comes from a folder outside the checkout, or `GOFLAGS` has `-modfile`
  or `-overlay`;
- an external tree feeds it;
- its command, its wrapper, a step or a script they start names `fastgate db`, `wrap-db` or
  the variable of a database session. A Rust target with `database` keeps its pass instead.

## Typecheck units

A `tsc`, `mypy` or `ty` unit keeps its pass when it ran over its full scope and found
nothing, not even a note. Its key holds:

- the content of the files its tool opens. For `tsc` these are TypeScript, JavaScript
  and JSON files and patches of packages, and for `mypy` and `ty` Python files and
  stubs. A config of the unit counts whatever its ending. A Rust or README edit
  therefore starts no typecheck;
- the name of every other file. A new, renamed or deleted file of any kind makes the
  unit run, because an import may now lead elsewhere;
- each link by the text it points at. A file that `tsc` reads through one counts where
  it lies in the checkout;
- the packages in `node_modules` for `tsc`, and those of the Python environment for
  `mypy` and `ty`;
- the tool, the unit's settings, the user's own config of the tool, and every variable.

After a run fastgate compares the files that the tool read with the key. When the tool
read one that the key does not hold, such as one outside the checkout, in a cache or in
Cargo's `target`, the unit stores no pass and `cache.why` names the file. A path in
`tsconfig.json`, `mypy_path` or `PYTHONPATH` that leads out of the checkout does that
on every run.

`--no-cache` on `gate` or `typecheck` runs every unit fresh, and `cache-inputs =
"never"` one unit always. The rest is as for a target: a unit with a finding under
`--no-cache` loses its pass for the same files, and the second look, one check in a
hundred, FG6036 and FG6037 work alike. `cache-inputs = "declared"` makes the key of a
unit no narrower, and an `ignore` rule takes nothing out of it. A unit whose tool reads
a file that `[cache] exclude` names stores no pass.

## What no key holds

A reused pass can be wrong when one of these decides the result. Give such a target
`cache-inputs = "never"`, or use `--no-cache` after such a change:

- a running service or a database that the target's `database` does not name, also when a test
  skips itself because the service is down;
- the network, the date or the time;
- a file outside the checkout, such as `../sibling/data.json` or one in the home;
- another branch, a deleted one too, and the settings in the repository's `.git/config`;
- a file's mode, apart from whether it can be run, and its time;
- a `*.log` file that Git ignores, and what a link to a `.cache` folder leads to;
- a program that a test starts by itself. Only a command's key holds the common ones,
  which `03_commands.md` lists. The same goes for a program of another package in
  Cargo's `target/`;
- a file in Cargo's `target/` that is no program, such as a type file that a generator
  writes there. Let the generator write it elsewhere, or give the targets that read it
  `cache-inputs = "never"`;
- a change in an ignored folder that the tests write into, when it was made and undone
  during one run;
- an installed package that a person edited by hand in `node_modules` or in a Python
  environment;
- a checkout with more than 5,000 files whose sizes and times a tool keeps equal while
  it changes their content.

A Go package that rested in a run over a change can hide a failure when:

- a file that is no Go source, or a variable, broke what the started program reads, and the
  change does not hold it: it was committed before the base, or Git ignores it;
- a started program reads Go source or builds it, and no string in the code names one of
  those tools. Examples are a script that the test starts by its own name, and a program in
  an ignored `bin/` that a person built again from the changed source.

Run `fastgate run` without `--changed` to rule this out.

## Declared inputs (`cache-inputs = "declared"`)

Setting `cache-inputs = "declared"` promises that a target reads nothing in the
checkout outside its packages, `reads` and `owns`. fastgate checks that promise
against the files the compiler and build scripts actually read:

- Any first-party file the compiler or a build script read outside the target's
  declared inputs (such as a root `README.md`, a gitignored generated file, or
  `.git/HEAD`) is stamped onto the pass record by its compile-time content hash,
  so no `reads` entry is needed for compiled files; editing or removing any such
  file prevents reuse. A file outside the checkout binds that pass to the
  checkout that built it, and private paths store only their hash.
- A CMake target's pass rests on every file that its compilers and CMake itself read,
  the system's headers too, so an upgrade of one runs the tests again. The modules
  that came with CMake count by its version. Worktrees share a pass that rests only on
  files of the checkout and of system folders such as `/usr`. Any other file outside
  the checkout binds the pass to its worktree.
- A symlink to a folder inside a package brings the files behind it in as inputs
  of that package, also those read only while tests run. Only files that Git
  tracks or would add count, as in the package itself. A symlink that leads
  outside the checkout prevents storing a pass and names the link.
- A folder that a build script or a proc macro watches is stamped as a whole:
  every name, file and link below it, gitignored ones too. No pass is stored
  when such a folder holds more than 10,000 files, a `.git` folder or the build
  output, or when it no longer holds what the build read from it, for example
  because a test or the build script itself wrote into it.
- A variable that a build script watches, or that a first-party crate reads with
  `env!` or `option_env!`, prevents storing a pass when the pass key leaves it
  out, such as `OLDPWD`, `TMPDIR` or `CARGO_BUILD_JOBS`. The reason names the
  variable. A registry or vendored crate that reads such a variable is not
  checked: use `--no-cache` after you change it.
- A compiler wrapper, a `rustdoc` or a test `runner` that a Cargo config or the
  environment names is an input: editing the program prevents reuse.
- A file that a test opens while it runs, outside its packages and through no
  symlink, cannot be seen by the compiler and stays the user's promise to list
  in `reads`.

List these in `reads` too, because neither Cargo nor the compiler names them to
fastgate:

- a file that only documentation tests read, when it is outside the package or
  Git ignores it, such as a `README.md` behind `#[cfg(doctest)]` or a file that
  a documentation test includes;
- a file in the checkout that the build script of a registry or vendored package
  watches. This helps only when an edit also moves the file's modification time.
  After an edit that keeps the old time, Cargo does not run that script again,
  and a wrong pass can be stored. Run `touch` on the file before the next run.

## Rust stale-build guard

Cargo relies on file modification times to decide whether a crate is fresh. When
a Rust test build or Clippy check runs, fastgate records the exact contents and
compiler version each first-party unit was built from and checks every unit
Cargo calls fresh against disk, forcing a single rebuild of any unit that does
not match.

Accepted trade-offs:

- First-party crates compiled by plain `cargo` outside fastgate, or brought in
  with a copied checkout, have no fastgate record yet and are compiled once more
  on the first fastgate run.
- Cargo's own blind spots stay, and `reads` does not help, because Cargo would
  not build again either:
  - any file that a build script reads, or a prebuilt library that it links, with
    no `rerun-if-changed` line for it. Add the line. Only a script that prints no
    such line at all has its package's files watched, without those Git ignores;
  - a proc macro that reads a file without telling the compiler about it;
  - a vendored package's source edited by hand. Use a `[patch]` path instead;
  - a new `foo/mod.rs` beside `foo.rs`, which the compiler refuses only when it
    next builds the crate.

## Retention

`fastgate cache status` lists retained ordinary results, cache history and run
artifacts. Use `--json` for the structured output. `fastgate cache prune`
previews which entries are beyond retention. Add `--apply` to perform the sweep.

Both also show the project's build lanes (`[rust.test] share-builds`), which
linked Git worktrees fill by default. A lane that no run took for 30 days goes
away by itself: at its end, every `fastgate run` removes such lanes of all
projects. This is the time after which logs go, and no setting changes it. A
prune removes every lane that no run holds, whatever its age. Both also remove
what is left of a removal that was stopped. The next run fills a new lane. A
lane heals itself: the next run removes what Cargo
did not make there, what changed after Cargo made it, and the builds of
checkouts that are gone.

They show the project's CMake build folders too, with the checkout each was made
for. A prune removes one when its checkout is gone or when no run used it for 30
days, and never one that a run holds. Every CMake run does the same by itself.

Set `max-pass-bytes` under `[retention]` in the fastgate home's
`fastgate.toml`. Limits apply per project and prune older entries first.
`max-trace-bytes` limits the notes kept beside the passes, such as why a target
last ran fresh. Logs in a custom directory follow that directory's own retention.
