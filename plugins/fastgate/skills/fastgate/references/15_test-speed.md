# Test speed: rules for fast verification

When a config runs more than an edit needs, start with `optimizations/00_index.md`. When the tests themselves are the cause, open `optimizations/12_tests-that-keep-their-pass.md`. This page owns the rules that keep a project's checks fast without weakening them, the Rust settings that make a test build write less, and the numbers for sizing database suites. fastgate already does the rest of the work this kind of page usually lists: it reuses passes (`04_reuse.md`), shares the machine through its queue (`06_queue-and-status.md`) and reports slow and flaky cases (`07_flaky-and-slow.md`).

## Three habits around the commands

`SKILL.md` § Prove a change lists the commands. Three habits keep them fast:

- When you land the branch yourself, run `fastgate merge <branch>` alone. It checks the merged tree once and moves the branch, so a full run before it on the same work checks the same thing twice.
- Run `--all` only when you doubt the selection itself, such as a boundary that may miss what a test reads, because a run over a change already reaches everything its paths touch.
- Wait for the command to exit, then read its verdict line, instead of polling its output, because only the verdict line is the result and each poll spends context on partial output.

## No number of threads or memory in a config

fastgate finds both by itself: each run measures what its tests used, and the next one asks for that. So a project's config names no number of threads, no memory and no share of the machine. A number that fits one machine is wrong on the next: it leaves cores idle on a larger one, and on a smaller one it asks for what is not there. A number that fits today is also wrong once the suite grows.

When a suite is slow, do not look for a number to raise. `fastgate analyze` says whether it waited, built or tested (`19_analyze.md`). Say these three things instead, where fastgate cannot know them:

- `parallel: true` on a `custom` whose script reads `FASTGATE_LEASE_THREADS`, because fastgate sees only the command line;
- a `request` for each thing that the tests share, such as a port or a folder. Where that can't work, `parallel: false` on a small group that holds only these tests;
- room for every worker in a service, or `at-once` in it (`18_resources.md`).

## Rules for fast verification

These hold for every check a project adds, and above all for a `custom` or a recipe that the project writes itself.

- Inside one command, run the checks that compile nothing before any check that compiles, because a formatting slip found after a ten-minute build wastes the build. fastgate already orders its kinds of check this way.
- Check prerequisites, such as a tool, a running engine or a free port, before a build starts, for the same reason.
- Inside one command, build independent pieces at the same time, because one after another the command waits on the sum of their times, and side by side on the slowest.
- Divide the threads fastgate grants a command, `FASTGATE_LEASE_THREADS` (`06_queue-and-status.md` § Threads and memory), between the lanes it starts, because four lanes that each take the whole grant start four times the compilers the queue allowed.
- When a project's own command keeps a built artifact between runs, reuse it only when every input matches: the source, the toolchain, the profile, the features and every variable that enters the build. A mismatch rebuilds, because an artifact built from other inputs proves nothing about this change. Leave out what does not change the output, such as the job count, so it causes no needless rebuild.
- Build the release profile only for a test that must run the shipped bytes, and give it a group of its own whose pass is reused. Every other check builds the dev profile with incremental compilation on, because fat LTO and one codegen unit run on one core.
- Keep the default suite of each app under about a minute warm. Put a test that needs more, such as a large corpus or a long fuzz, in a group with `when: asked` or `change`, because the default suite runs on every change that reaches the app.
- Keep each failure whole and each green small. A `custom` prints its counts when it passes and its whole finding when it fails, because a cut failure cannot be diagnosed and passing lines spend a reader's attention on nothing.
- Let the exit status decide the result, never the text, because a tool's wording changes between versions.
- Measure one variable at a time, and say which build was cold, which warm, and which ran after one edit, because the three answer different questions and a time without its cache state cannot be compared. `fastgate times` gives each case's history.
- Run each check once for each set of inputs. When a later step asks for a check that already passed on the same files, read its stored pass instead, because its result cannot change.

## Rust builds that write less

fastgate already builds Rust tests with no debug info (`profile: { debug: 0 }` in `.fastgate/languages/rust.yaml`) and shares build folders between worktrees (`share-builds`), so these settings change its runs only under `debug: project` (`20_boundaries.md` § Rust). They matter for every other Cargo build: plain `cargo test`, rust-analyzer, and a `custom` or a recipe that calls Cargo. Put these two sections in the root `Cargo.toml` of every Rust workspace:

```toml
# The test profile inherits dev. A panic or a backtrace still names the file and line, because
# those come from the panic's own location data, not from debug info.
[profile.dev]
debug = "line-tables-only"

# "*" is every package that is not a member of this workspace: the dependencies.
[profile.dev.package."*"]
debug = false
```

Cargo rewrites each test binary whole after an edit, and full debug info is most of each binary. On one measured workspace, one edit wrote 15.1 GB to disk with full debug info and 4.3 GB with this profile. A cold test build wrote 25.1 GB and took 138 s with full debug info, and wrote 7.6 GB and took 103 s with this profile. Set `CARGO_PROFILE_DEV_DEBUG=full` in the shell for a debugger session, so the debugger shows variables in the workspace's crates.

- Leave `CARGO_INCREMENTAL` on, as Cargo's default has it. On the same workspace, a test build after a one-line edit took 15.7 s with it and 56 s without.
- Never export one `CARGO_TARGET_DIR` for every checkout yourself, because checkouts then wait on Cargo's build lock and rebuild each other's workspace crates. Let `share-builds` share fastgate's builds instead.
- Use no compiler cache such as sccache. The workspace's own crates set the pace, and their cache keys include the checkout's path, so another checkout never hits them, while every miss writes each compiled piece twice. On the measured workspace it saved about 7 % of a full run.
- A heavy integration test behind a feature (`14_tests-and-suites.md` § Rules every suite keeps) also skips its compile and link in the default build. On the measured workspace the test binaries took 765 MB without the switch and 324 MB with it, with every default test kept:

```toml
# The member crate's Cargo.toml.
[features]
heavy-tests = []                      # off by default

[[test]]
name = "full_corpus"                  # tests/full_corpus.rs
required-features = ["heavy-tests"]   # without the feature, cargo neither builds nor runs it
```

## Database suites

- One PostgreSQL server takes about 175 new connections a second through Docker Desktop's port forward. The forward opens a new connection from its VM for each one, the VM has about 10,500 source ports per container address, and a closed connection holds its port for 60 s. Eight workers opening about 420 connections a second through one server used the ports up in about 25 s, and every later connection closed before PostgreSQL saw it: psycopg reported `server closed the connection unexpectedly`, and sqlx `unexpected response from SSLRequest: 0x00`. Above about 175 a second, reuse connections, such as one pool per worker, or start two servers, each for a part of the groups.
- A server under a large suite takes about 200 to 260 MiB, and a small suite's about 75 to 125 MiB. Hold it to `$FASTGATE_MEMORY`, because the queue's grant does not bind a container.
- A server of its own for each worker of a test program costs a start and a migration each. One server with a copy for each test costs milliseconds.
