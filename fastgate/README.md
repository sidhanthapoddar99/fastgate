# fastgate (the program)

The `fastgate` command-line program: one Cargo workspace, one crate per job. The [`AGENTS.md`](../AGENTS.md) at the repository root lists the crates with their jobs, and each crate's folder has a README.

## Run it on the host

From this folder, with the toolchain that this folder's `rust-toolchain.toml` pins (Rust 1.100.1 with clippy and rustfmt):

```sh
cargo run -p fastgate -- --version
cargo build --release          # target/release/fastgate
```

## Test it

From the repository root, run `fastgate run --only tests` for the workspace's unit
tests, integration tests and doctests. It is the installed fastgate that tests this
one. Run `fastgate run tui --filter theme::` for the tests of one crate group
whose names hold a text. `fastgate run` checks everything, and with `--delta main`
what a change reaches: rustfmt and Clippy, Clippy for the macOS and Windows targets, the tests
and `./ctl check`. `fastgate merge <branch>` lands a branch on main after one
full run on the merged tree.

## How it behaves

[`plugins/fastgate/skills/fastgate/references/`](../plugins/fastgate/skills/fastgate/references/) says how to configure and use fastgate: boundaries, languages, recipes, resources, the commands, the queue and the cache. This section holds only what those pages leave out. Inside the program a group of tests and a `custom` are both a target, a lint, format or type check is a unit, and a block of a recipe is a step. Messages use these words too. In `--json`, `targets` lists them all, each with its `kind`.

### Languages and tools

- The options of `ty` go in `ty.toml` or in `[tool.ty]` in `pyproject.toml`.

### Selecting Bun files and running Vitest under Bun

A group of Bun tests can name an exact set of files:

```yaml
# .fastgate/boundaries/web.yaml
paths: [web/**]
language: typescript

test:
  browser:
    files: ["web/src/**/*.test.ts", "!web/src/native/**", web/src/native/layout.test.ts]
```

Patterns apply in order. A leading `!` removes matches and a later pattern can bring one back. The last match wins. The runner selects regular files Git tracks or would add, skips deleted files and stops if nothing matches. It records the sorted filenames in the pass key and gives that list to Bun with `./` prefixes. Use `bunfig: bunfig.unit.toml` for a settings file of its own. Its contents count in the pass and Bun runs without parallel workers loading the default config.

`files` starts at the project's main folder, also when the group has a `root`. When a recipe makes a copy of the sources, set `root` to the copy: the runner selects from the real files and requires matching copies at the same relative paths below `root`.

`runtime: bun` starts the installed Vitest script with Bun. The default runtime is Node. The pass counts the runtime and Vitest versions.

### Runs and the queue

- Fastgate names a job's own hard memory cap when it verifies a cap hit. This includes kills that also take down the launcher.
- Queue recovery releases abandoned charges when it can prove the work retired or the launch could never start.
- A command with its own job starts with the standard cold memory request. Recent passing runs at the same width and tool-width settings can raise that request within the existing admission caps. Shared serial and enclosing leases keep their own memory budgets.
- A check or a recipe cannot set environment names that begin with `FASTGATE_LEASE`, because the queue sets them.

### Recipes

Each block of a recipe is kept by itself. fastgate writes down what the block depended on and the
content of the files that it made, never a copy of them. It runs again when one of these changed. When
it makes the same content again, nothing behind it runs. When something that it reads changes while
it runs, the checks go on with what it made, and the next run makes it again. When a block fails, the
checks that need it can't run (FG6025).

### Scheduling

Fastgate starts ready targets with the longest median full runs first.
Ties and targets without timings keep their selection order. When other jobs
need the cores, a test that mostly waits for a service first gets its measured CPU use,
rounded up to a whole thread within its ceiling. Unclaimed threads remain
available to it.

### The built-in Rust runner

The built-in Rust runner uses Cargo to build test executables and libtest to list
their cases. A parallel pool starts a separate process group per case inside
the target's allocation. A Linux subreaper retires descendants that leave
the group. The runner applies the case timeout and records the result after cleanup.

The Rust runner starts ready cases that failed last time first. Within each group
it starts the cases with the longest recorded p95 passing times first. Cases from
edited packages take priority among equal or missing times.
These priorities only change the order. With `refresh: each-test` each Rust test gets
its own copy of a service's data. fastgate makes copies ahead of the tests, inside the
run's own share of the machine.

For a completed native Rust case, fastgate reads a verdict from libtest's
deprecated `--logfile` flag. This file carries the case outcome separately
from subprocess output. A harness that rejects the flag or exits without a
verdict leaves the case could-not-run. The flag can be replaced when libtest
offers a separate stable verdict channel.

Changed selections use Cargo metadata. fastgate keeps Cargo's answer for each
checkout at `cache/<project>/cargo` in the home, and a later run takes it
while Cargo, its configs, every manifest, the lock file and each file that Cargo
makes a target of by its place are unchanged since before Cargo was asked; anything
else asks Cargo again. A leaf edit can build one package, an
integration-test edit can build one named harness, and a shared crate edit can
build its dependent packages. Changes to manifests or an uncertain mapping keep
the configured selection. Default Rust runs also run the doctests, in one Cargo
call over the same packages, so Cargo uses the libraries it already built. For
that call fastgate stands in for `rustdoc`: it skips the packages that turn
doctests off and says whose suite follows. A project that names its own
`rustdoc` gets one call per package. When the tests do not build, the doctests do
not run, as with `cargo test`, and the target's log says so. Use a single-token
`--filter` for a doctest name fragment.

For compile-only WASM work, use a `custom` that passes
`--target wasm32-unknown-unknown` to Cargo. Cargo writes that build below its
target triple, so the native profile retains its own artifacts.

### Platform capabilities

Every platform runs one execution model. The queue starts each run through
`fastgate __launch`, which holds the command until admission authorizes it and
then supervises its whole tree. Exec's isolation layer is the only code that
knows how a platform holds that tree, through a closed set of backends:

- Linux: a systemd slice through the user manager, or a process group that
  fastgate subreaps.
- Windows: `job`, a run Job Object its launcher holds, which caps the run's
  committed memory and accounts for every process in it.
- macOS: `darwin`, a session its launcher leads, with process groups inside. It
  reports `memory cap: advisory`: it samples each member's footprint and stops
  work that exceeds the declared limit. An observed session escape leaves
  retirement unknown and keeps the lease. A command that starts or ends a
  service also holds a lock through its input, so a later fastgate can tell
  that nothing of a killed one is left before it runs the service's cleanup.

A run's guard is refused only where the host's backend reports that it cannot
hold the memory cap the run needs. The run engine and the whole CLI take one
path on every platform: a target, a case, a capture and an interrupt all go
through exec's producer home, which places, ends and retires a process the way
its backend can prove. `ctl check` fails a platform fork there.

The macOS and Windows backends are cross-checked from Linux. Native runtime
verification remains open. A database is a service in `.fastgate/resources/`,
as any other. Default binary builds bundle SQLite on each platform.

### Project rules

`fastgate inspect` checks the current checkout against the project's
[file and folder rules](../README.md#project-rules). A rule can require
`./clippy.toml` beside each matching `Cargo.toml` without reading the
manifest. Give `value` and `reads` together to use data inside a file.
The report counts the places each rule checked. A rule matching nothing
fails even at `level: hint`. Use `fastgate inspect --rules <path>` to look
up rules before editing a path.

### Drift

`fastgate drift` checks tracked changes against `HEAD` by default. Use
`--base main` to compare with a merge base. It flags added test exclusions
and relaxed integer bounds with matching units. It also flags folders
touched by five or more fix or revert commits in the last 24 hours when
those commits did not reduce the net text line count. Use `--json` for
structured diagnostics.

The answer is the same from every folder of the project. Earlier versions
looked only at the current folder and below it. A script that runs `drift`
in a subfolder can now exit 1 for a finding elsewhere in the project.

### Reserve for one command

By default fastgate leaves 25% of CPU threads free. On a dedicated machine,
`fastgate run --set reserve.cpu=0` allows admission up to the machine's full
width. Active grants, project limits and the process's own limits still apply.
Use `--set reserve.memory=10%` or `--set reserve.memory-floor=1GiB` to
change the memory reserve or minimum free memory for this invocation.
These settings also work with queue exec.

Only the home's `fastgate.yaml` can keep `reserve`. A project cannot set it.
`fastgate config show --set reserve.cpu=0` identifies the flag. Both
`run --json` and the saved report show configured settings in `reserve`.
A null memory value uses the automatic reserve. The `admission` field gives
the granting run ID, the grant in threads and bytes, and the reserve and
floor that applied when the queue admitted the run. These can include
protections held by other runs. A fully reused run needs no grant and reports
`admission: null`. An inherited grant names the parent that owns it.

A parallel run can gain CPU after admission when another run releases it.
The queue serves existing waiters first and keeps each run inside its original
memory limit and project caps. New targets can use the extra threads. An
already running command keeps the width it started with. The admission fields
continue to describe the initial grant.

### A run that is alone, and the priority of runs

Two keys of `reserve` in the home's `fastgate.yaml` change what fastgate leaves to other
programs. `fastgate setup` and the live view's Global page show both.

- `idle-cores: lend` lets a run that is alone use the threads the reserve
  keeps free, less what other programs use. When a second run comes, the first
  goes down to its even part as its running tests end. A run of a single target
  borrows only when that is a Rust target. The default is `keep`.
- `priority: low` makes everything a run starts give way to other programs.
  The default is `normal`. Containers keep the priority Docker gives them.

On a desktop, use `lend` only together with `low`.

### Disk reserve and temporary files

Set `reserve.disk-floor` in the home's `fastgate.yaml` to a
byte amount or percentage, which then counts as written. The default is `5%`
of the disk, and never more than 40 GiB. Before starting work,
fastgate checks the filesystems that hold the checkout, its known outputs,
and fastgate's files. If free space is still below the floor after any
configured reclamation, the run does not wait: it exits 3 with FG8041, names
each disk and what takes the most there, and says when `fastgate cache prune` can free more.

On Linux, a run's `TMPDIR` lies in RAM: in `/tmp`, or in `/dev/shm` where `/tmp`
is on disk. Set `FASTGATE_TMPFS_DIR` to an absolute path to an existing
private or sticky directory on tmpfs to choose another one. Fastgate then also
stages target and preparation logs there. It charges this space
to the same run grant and publishes the bounded logs under
`FASTGATE_HOME/logs` as work finishes. The coordinator's progress log
continues to stream to the home. Fastgate makes no mounts.

### Run write cap

Use `fastgate run --write-cap 1073741824` to stop a Linux run after its
observed writes exceed 1 GiB. The cap covers the selection under a single run
lease. A cap of zero stops the run on the first observed write charge.
A run reports `enforced` when it verifies delegated I/O accounting and a
readable `io.stat` counter, or `sampled` when it uses `/proc` I/O counters from its
verified process tree. Both counters are polled, so writes can exceed the cap
between readings. Process sampling can miss short-lived descendants that
leave no waited-child charge. The cgroup counter follows kernel block I/O
accounting, so delayed writeback may appear after the last reading.

Exceeding the cap, requesting a cap on a platform other than Linux, or running
without an available counter gives exit 3.

### Log limits and pruning

New execution logs and reports live under `FASTGATE_HOME/logs`, which
defaults to `~/.fastgate/logs`. `fastgate run --log` must
point into that directory. Each text log is capped at 4 MiB. When all log
writers are idle, fastgate removes logs older than 30 days, or than `cache-days` says, and removes
the oldest files until the directory has at most 256 MiB of logs and
reports. It does this at most once an hour, unless 16 MiB of logs and
reports were written since the last time, so the directory stays under
272 MiB and an old log may stay an hour past its 30 days.

`fastgate cache prune` previews the stored passes and cache history over their byte
caps, the build lanes no run holds, and the build folders of CMake and of lints that
nobody needs. Add `--apply` to remove them. It keeps refusal records.

fastgate keeps builds in its home: the build lanes, CMake's folders, and the folders that
lints and typechecks build in. Once a day, after a run printed its answer,
it removes such a folder of any project when its checkout is gone, or when nobody used it for
30 days, and says so in one line. It never removes a folder that a run holds, and never a project's
own `target/`, `node_modules` or output. When a disk is below its floor, the run that the floor would
stop does this first. If that is not enough, it removes one build folder after the other until it is:
the one unused longest first, and of those last used on the same day the largest. So a build of the
last 24 hours goes only when no other is left.

A folder that goes too early costs a cold build, and one that stays costs only space, so a folder
stays when fastgate is not sure. A checkout on a drive that is not mounted, or on a network share,
is not gone. The folder also says which machine or container saw the checkout, and another one that
shares the home never calls it gone. A clock can be wrong, so these days count only when two looks,
at least a day apart, find the folder unused. A lint folder that fastgate 0.7.0 or older made does
not name its checkout. It goes after those days, and never while a program has a file in it open
(only Linux and Windows tell that).

Older versions of fastgate ran PostgreSQL servers of their own for tests. When the home
still has their folder, `db`, the same look removes the containers that those versions started for
this home and then the folder. It goes by the labels that they put on each container, leaves a server
that a run of an older version uses, and gives Docker 5 seconds for each answer. When a container
stays, the folder stays too, one line says why, and the first run of another day tries again.

That look, the one for old temporary projects and run graphs, the two below and the one for old
Rust builds are one: the file `cleanup/last-look.json` says when it was, and a run that finds it done
today does nothing more. It takes two seconds at most, after the answer, and what it did not reach is
for the next answer.

Two settings in the home's `fastgate.yaml` say how many days fastgate keeps what it wrote:

- `retention.history-days` (default 90, 7 to 365): what each command ran, what failed and why, the
  sums per day. Only days with commands count, so a machine that
  was off keeps what it had. The newest 50 runs of each target stay.
- `retention.cache-days` (default 30, 1 to 30) sets how many days to keep unused logs, reports
  and build folders. A graph stays one day longer. Results older than 30 days never answer.

`fastgate projects` shows what the next cleanup would remove. The `max-pass-bytes` limit
applies to files eligible for manual pruning. Graphs have their own retention.

### Rust build folders

On local Linux and macOS disks, fastgate checks for growth after a Rust run, at most
once every 15 minutes per checkout. It walks the Cargo build folder only when its layout
changed since the last look, without holding Cargo's locks during the walk. A large folder
gets one warning a day.
To change the limit for this machine, put this in `~/.fastgate/fastgate.yaml`.

```yaml
retention:
  checkout-builds: 40GiB
```

Above that limit fastgate tries to get back to 80% of it. It removes older copies of your
crates, even from plain Cargo. Copies from older compilers go first. It keeps the newest
copy per package, target, kind and profile and the units fastgate saw in the last day.
Cargo leaves no use time for a fresh unit. Switching features may mean compiling again.
Besides compiling again, a plain `cargo test` that runs at that moment can fail to start
an older test program, and a second start repairs it.

Dependencies, build scripts and older layouts with separate fingerprints stay. A busy
folder waits for a later look. These rules can leave the folder above the limit.
Run `fastgate cache prune` to preview or add `--apply` to clean now. On macOS this skips
saved results and traces. For more space, `cargo clean --workspace` removes even the newest
workspace builds. Use `0` or `never` to turn off size checks and trimming completely.

A run also cleans Cargo's `incremental` folders, at
most once a day for each build folder: the checkout's own, when it lies in the checkout, and
the build lanes and lint folders of every project. It removes a crate's version when no build wrote it for two
days, the profile was built in on two later days, and eight newer versions of that crate are there.
It starts after the answer is printed, takes Cargo's own locks without waiting, and stops
after about two seconds. `fastgate cache prune --apply` does the checkout's at once, and
`retention.old-builds-after-days` sets how many days unused make a build old (default 2, up to 30; 0 turns off this cleanup and that of the build folders above, and then only `fastgate cache prune --apply` removes them), and `old-builds-keep` how many of each crate always stay (default 8, 1 to 32).

### The run graph

A project's run graph decides reuse. It records what each check read, what it found and
whether it passed. An uncertain answer always runs the check.

It lies at `run-graphs/<name>-<hash>` in fastgate's home. The hash is of Git's common folder and the
project's path in the repository, never of the configured ID, so every worktree meets in one graph
and a second clone has its own. A small file in the folder, `place.json`, names the project ID of the
last run, the Git folder and the path. `fastgate projects` finds a project's graphs by it.
The folder is made when the first run starts something. The look of the day removes a graph that no
run used for 31 days, a day more than `cache-days`, and after seven days one whose repository is gone. It moves the folder away
while it holds the graph's own locks, so no run writes into a graph that goes.

A run writes one row for each target and check that ran: the files, tools and settings that the
result rests on, what was asked, how it was built, which cases it found and how it ended. It reads
and hashes no file for that. Where it does not know one of these, there is no row. So a lint or type
check with findings has one, with the files that it covered. A build that broke off has none, because
nobody knows what else it would have read. A start is written before the first process, a failure is
on the disk before the run reports it, and the rows follow at the end. A run answered by the graph
writes nothing, except when its worktree takes a result over for the first time: then the graph notes
which work that worktree used, and the result gets no new age. One with `--no-cache` looks nothing up, so it has no keys and writes no rows. It tells
the graph only that a target ended red.

A row names each fact that no file holds: the version of a tool, the ID of a container's image, what
stands for a service. An image's ID stands there as it is, and of every other value only a keyed
digest, because it may hold a secret. A name that holds the value of a secret variable is masked, and
a result that rests on such a file answers nothing, because its name leads nowhere. Of a service it
keeps its settings apart. It also points at a list of all files of the checkout, as the look before
the run found them. A worktree's first list holds all of them, and each later one only what moved. The
list is there to be read by a person and decides nothing.

A target that borrows a service waits for the owner to publish its green result.
The worker ends its attempt in the graph and hands the row to the owner of the service, which writes
it once the service has ended well. If the target failed anywhere meanwhile, the graph refuses it.

A lookup verifies the recorded files and build, then checks the inputs again before accepting
the proof. A failure invalidates earlier results for the same inputs across worktrees. If those
inputs cannot be determined, the graph withdraws every result for the target, including its
test programs. Use `fastgate why <check>` to see why a check ran.

A run that is killed cannot end what it began. So each process of a run holds the lock of an empty file
in the graph's folder `1-runs` from before its first start until its last end. The system frees the lock
when the process ends, however it ends. The next run that starts something finds the file, ends what the
lost run began as a failure of that moment, and then removes the file. So no green from before the kill
answers, and that of the next run does. An attempt without a live owner counts as lost.

The graph has a thread of its own, and a run stops waiting after a timeout. Whatever goes wrong
there, the run goes on without it, and one line in `run-graph.log` in the run's folder says why. A graph
that is damaged or denies access to its log or pack is put aside in `1-spoiled` when the folder
allows it. A new graph starts there so a failure cannot be hidden by restoring file permissions.
On a full disk the results of a run are lost, and what ends an older one goes into room that the log
keeps free for that. After the answer, a command folds a log of over 1 MiB into the graph's packed
files. The look of the day begins a graph anew that takes over 1 MiB and over 100 times the room of the
newest result of each target and check, plus four times the room of the files of all its worktrees. A
line says so. It does that only while no run writes into the graph.

### Retry-aware JUnit reports

For a `custom` with `report: junit`, fastgate fails the run as flaky
if a case passes after a retry. A report that omits retry counts can still
supply a verdict for the current run.

Use a reporter that writes a `fastgate.retries` property on each testcase.
Its value is the number of retries that ran, including zero for a
first-attempt pass. Fastgate also recognizes the `flakyFailure`,
`flakyError`, `rerunFailure` and `rerunError` elements for retried cases.

- pytest needs no report, because fastgate sees every retry itself.
- For Vitest 5.1, copy [vitest-retries.mjs](reporters/vitest-retries.mjs)
  into the project. Pass `--reporter=./vitest-retries.mjs` to `vitest run`.
  It writes only when `FASTGATE_JUNIT` supplies a path.

Fastgate runs each Rust case once. For a `custom`
without a report, fastgate uses the whole command's exit status.

To run the live reporter fixtures with the pinned Node and Vitest of [live-tools](live-tools/README.md):

```sh
../scripts/common/memory-scope.sh -- bash ../scripts/release/live-tests.sh runners::retry_reporters
```

### Lock files

`Cargo.lock` is committed, because the program is a binary and its builds must be repeatable.

## Stack additions

The workspace reads its config, YAML 1.2, with saphyr-parser and saphyr 0.4.1. Parser events keep each key’s location and expose anchors before expansion. Saphyr resolves plain and quoted values.

The pass lookup uses brush-parser 0.5.0 for shell commands and Oxc 0.163.0 for JavaScript and TypeScript. The parser, syntax tree, visitor, allocator and source type crates let it find program arguments in scripts without running the scripts or treating log messages as commands. Their default features are off. Oxc uses textwrap and ICU to display diagnostics. brush-parser requires peg for shell grammar, cached for repeated words and tracing for instrumentation. Its UUID and futures dependencies are specific to WebAssembly.

The queue uses notify 8.2.2 for native filesystem events on live lease and ticket
records. A coordinator can react to a release while its own workers are busy.
A notification only wakes the coordinator. The queue lock and a new capacity
check decide how many threads it can take.

zip 9.10.0 writes the one file `fastgate export` makes, with only its `deflate-flate2-zlib-rs` feature, so it deflates through zlib-rs, which is pure Rust, and every target builds without a C compiler; it brings no other method and no encryption. `fastgate-store` finds the Downloads folder beside the account's home, through the workspace's existing dirs-sys, which it now takes on every system: the XDG download folder on Linux and the Downloads known folder on Windows.

The check for known vulnerabilities uses pep440_rs 0.7.3 to compare Python versions, whose order has epochs, release candidates and local parts, and cvss 3.0.0 to turn a record's CVSS vector into a severity, because most records give only the vector. jsonc-parser gives serde values for Bun's lockfile, and rusqlite binds unsigned numbers, each through one more feature.

aho-corasick 1.1.5, which regex already brings, finds every secret of a run in one pass over a text. A run holds one password for each database copy, so a search for one secret after another took longer with each case.

pulldown-cmark 0.13.6 parses Markdown for Rust doctests. Only code examples can invoke Rust file macros. The parser needs neither the command line nor the HTML renderer.

zbus 6.8.0 builds and reads the D-Bus messages that `fastgate-exec` exchanges with the user's systemd manager on Linux. fastgate keeps its connection to the user bus, so reading a unit or stopping it costs a message instead of a `systemctl` or `busctl` process. The product takes only zbus's `core` feature: the messages, with no connection and no async runtime, because one blocking socket is all a call needs and it works when no thread can be started. `fastgate-fake-systemd`, a test-only crate, plays the bus itself and adds `p2p` and `default-rt`, zbus's own small executor, so a test changes one call to the manager and the rest go to the real one; futures-core 0.3.34 gives the `Stream` trait its message stream implements.

The root `AGENTS.md` lists the stack. These are the crates added beyond that list, each with its reason. Every one is declared once in `[workspace.dependencies]`.

sha1 0.11.0, for Git blob identities. Ordinary file keys also use SHA-256 to bind the working bytes. The binary uses clap for argument parsing. The built-in Rust runner drives Cargo and libtest directly. Crates added with the command line and the home, each declared once in `[workspace.dependencies]`: serde_json, for every `--json` document; strsim, for the closest name to a typo; rusqlite for the home's store, with SQLite bundled by the default build on every platform; sha2, for derived project IDs, and in `fastgate-base` for the key that tells an agent's sessions apart; tempfile, for atomic writes in the home's own folders, and in `fastgate-analytics` for the private copy an export reads the store from; libc, for opening `VERSION`, rustix in `fastgate-store`, which opens the checkout lock without following a link, in `fastgate-base`, which opens a file in a shared folder, such as a runner's report, without following a link or blocking on a pipe, and in `fastgate-lang-rust`, which lets a run's processes inherit the lock of their build lane; jsonschema, a test-only dependency that checks each document against its schema. Crates added with the config: toml and jsonc-parser, because every error must name its line and column; globset, so includes and rules match paths the same way; schemars, so the committed schemas cannot drift from the types, behind `fastgate-workspace`'s `schema` feature, which only the CLI turns on, so the other crates and the cross checks build without it; regex, test-only, which checks the duration and name patterns against their checks. Crates added with the runners: quick-xml 0.42.0, which reads the JUnit report a runner writes; toml in `fastgate-lang-rust`, which reads the Cargo manifests that find the workspace root, for `check` and before each `run`; nix 0.32.0 with only its `event`, `fs`, `process`, `resource`, `signal` and `user` features, which opens a target's folder and the files a child wrote in it without following a link, makes fastgate a child subreaper and reaps its targets, reads the kernel's waited-child write charge, and on macOS finds the account's home in the password database; rustix 1.1.6 with its process API, which signals descendants through pidfds so a reused process ID cannot hit other work; signal-hook 0.3.18, which catches SIGINT, SIGTERM and SIGHUP on a thread, so a stopped run kills its processes and exits 130. The queue also uses rustix to open queue files and folders, wait on a process, and signal it through a pidfd. It uses signal-hook's flag API so the launcher can end the run's tree on cancellation. `fastgate-lang-rust` also uses the existing sha2 dependency to isolate each RAM Cargo namespace by its workspace and original output path. Crates added with the lint units: toml and jsonc-parser in `fastgate-lint` too, to follow config inheritance during checks, and rustix 1.1.6 to apply Linux CPU grants through safe system-call bindings. The findings module in `fastgate-diag` takes serde_json for its documents. Clippy coverage uses the workspace’s existing `syn` parser to follow Rust module declarations and corroborates them with Cargo compiler dep-info. Modules behind unknown configuration, macros, block-local declarations, or unreadable and unparseable sources earn no coverage. Crates added with the live view: ratatui 0.30.2 without its default features, with `crossterm_0_29` and `layout-cache`, in `fastgate-tui` only, because it draws tables, bars and sparklines on any terminal and its test backend lets the screens be compared as text; toml_edit 0.25.21 in `fastgate-tui`, because saving the theme must keep every comment and key a person wrote in `tui.toml`; the run view adds no crate, because it draws with ratatui's styled lines and crossterm's cursor and clear commands; rustix's `termios` feature, which tells whether bare `fastgate` is the terminal's foreground job, and its `pty` feature for the CLI's tests only, which give that check a real terminal. Added with the run graph: crc32fast 1.5.6 in `fastgate-graph`, for the check sum of every frame and block it writes, because it uses the processor's own instructions for it; rusqlite is there for the tests only, as the judge that the graph's answers are held against. `fastgate-exec` takes toml for one test only, which reads every crate's manifest and checks that its tests turn the scratch guard on.

On Linux, `fastgate-exec` uses systemd command-line tools for bounded unit operations. The native case supervisors use libproc for process-group membership on macOS and firehazard for Job Object operations on Windows. `fastgate-base` names a process by its ID and birth on every platform: it reads the birth from libproc on macOS and from winsafe's `GetProcessTimes` on Windows, reads the Windows boot counter through winsafe's `advapi` registry calls and the macOS boot session UUID through the `sysctl` crate's safe `kern.bootsessionuuid` read (nix and rustix have no `sysctlbyname`), so a record names the boot it was written on, and waits for a macOS process to exit through nix's `event` feature, a safe kqueue with a `NOTE_EXIT` filter, which no other binding in the workspace offers without `unsafe`.

The workspace uses `ignore` 0.4.35 with default features off to compile
directory-local Git patterns from already loaded bytes. The existing checkout
listing supplies the paths, so no second directory walk is needed.
