# Test speed: rules for fast verification

This page owns the rules that keep a project's checks fast without weakening them, the Rust settings that make a test build write less, and the numbers for sizing database suites. fastgate already does the rest of the work this kind of page usually lists: it reuses passes (`04_reuse.md`), shares the machine through its queue (`06_queue-and-status.md`) and reports slow and flaky cases (`07_flaky-and-slow.md`).

## How to use the commands

- While you work, run the narrowest check: `fastgate run <target> --filter <case>`, then `fastgate run --changed <base>`. A focused run takes seconds and reuses every pass it can.
- Before you hand work over, run one `fastgate gate --delta <base>` over the whole change, where `<base>` is the commit or branch the work started from.
- When you land the branch yourself, run `fastgate merge <branch>` alone. It gates the merged tree once and moves the branch, so a gate run before it on the same work checks the same thing twice.
- Run `--all` only when you doubt the selection itself, such as a boundary that may miss what a test reads, because a run over a change already reaches everything its paths touch. `fastgate plan --explain <path>` shows why a path reaches what it does.
- Wait for the command to exit, then read its verdict line, instead of polling its output, because only the verdict line is the result and each poll spends context on partial output.

## Rules for fast verification

These hold for every check a project adds, and above all for a command unit or a step the project writes itself.

- Inside one command, run the checks that compile nothing before any check that compiles, because a formatting slip found after a ten-minute build wastes the build. fastgate already orders its rungs this way.
- Check prerequisites, such as a tool, a running engine or a free port, before a build starts, for the same reason.
- Start what a suite needs in a step before the suite starts (`14_tests-and-suites.md` § Docker services), because a suite that meets a refused connection fails after its build and names no cause.
- Build the release profile only for a test that must run the shipped bytes, and give it a target of its own whose pass is reused. Every other check builds the dev profile with incremental compilation on, because fat LTO and one codegen unit run on one core.
- Keep the default suite of each app under about a minute warm. Put a test that needs more, such as a large corpus or a long fuzz, in an opt-in target, because the default suite runs on every change that reaches the app.
- Keep each failure whole and each green small. A command unit prints its counts when it passes and its whole finding when it fails, because a cut failure cannot be diagnosed and passing lines spend a reader's attention on nothing.
- Let the exit status decide the result, never the text, because a tool's wording changes between versions.
- Measure one variable at a time, and say which build was cold, which warm, and which ran after one edit, because the three answer different questions and a time without its cache state cannot be compared. `fastgate times` gives each case's history.
- Run each check once for each set of inputs. When a later step asks for a check that already passed on the same files, read its stored pass instead, because its result cannot change.

## Rust builds that write less

Keep line numbers for the workspace's own crates and drop debug info for dependencies, in development and test builds. Put these two sections in the root `Cargo.toml` of every Rust workspace:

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
- Never export one `CARGO_TARGET_DIR` for every checkout. Each checkout keeps its own `target/`, because one shared folder makes checkouts wait on Cargo's build lock and rebuild each other's workspace crates.
- Use no compiler cache such as sccache. The workspace's own crates set the pace, and their cache keys include the checkout's path, so another checkout never hits them, while every miss writes each compiled piece twice. On the measured workspace it saved about 7 % of a gate. A worktree that keeps its own warm `target/` gives the same reuse without the second copy.
- Put a heavy integration test behind a feature, so the default build skips its compile and its link. On the measured workspace the test binaries took 765 MB without the switch and 324 MB with it, with every default test kept:

```toml
# The member crate's Cargo.toml.
[features]
heavy-tests = []                      # off by default

[[test]]
name = "full_corpus"                  # tests/full_corpus.rs
required-features = ["heavy-tests"]   # without the feature, cargo neither builds nor runs it
```

Then give it an opt-in Rust target with `features = ["heavy-tests"]` (`14_tests-and-suites.md` § Rules every suite keeps).

## Database suites

- One PostgreSQL server takes about 175 new connections a second through Docker Desktop's port forward. The forward opens a new connection from its VM for each one, the VM has about 10,500 source ports per container address, and a closed connection holds its port for 60 s. Eight workers opening about 420 connections a second through one server used the ports up in about 25 s, and every later connection closed before PostgreSQL saw it: psycopg reported `server closed the connection unexpectedly`, and sqlx `unexpected response from SSLRequest: 0x00`. Above about 175 a second, reuse connections, such as one pool per worker, or raise `shards` on the `[database.<name>]` table.
- A server under a large suite takes about 200 to 260 MiB, and a small suite's about 75 to 125 MiB. The server is a container, so the queue's memory grant does not bind it; `[db] memory` in the global config caps it.
- Set `connections-per-case` to the most connections one case opens at once, such as its pool's size, because each case reserves that many and a number far above the need runs fewer cases at once (`02_config.md` § A fresh database for each case).
- Each pytest-xdist worker adds a server start and a migration, which only a suite that runs for many seconds repays. A suite of a few dozen fast database tests runs fastest in one process on one copy: a `command` target with `database`, such as `command = [".venv/bin/pytest", "tests/db"]`.
