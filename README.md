# fastgate

**One gate for coding agents that share a machine.**

fastgate picks the checks a change needs, runs them with each language's own tools, and shares one machine fairly between every agent, worktree and project on it. A check that could not run is never reported as a pass.

> **Status: early, Linux first.** fastgate runs today on Linux with systemd. There is no prebuilt release yet, so you build it from source. The macOS and Windows builds compile, but nobody has run them on a real machine yet. Expect breaking changes before 1.0.

## Why

Coding agents now work in parallel: several projects, several worktrees each, all on one machine. The test tools they call were built for one person running one suite at a time.

This is what that cost on NeuraSutra Studio, a large Rust, TypeScript and Python repo, measured in November 2026:

| Problem | Measured |
|---|---|
| Waiting on tests, per branch | 50 to 75 minutes |
| Runs of the database suite per branch, mostly repeating checks that had already passed | 8 to 28 |
| Build files across six worktrees | 357 GB |

And nothing was in charge of the machine: 3 projects with 5 worktrees each could start 15 test runs at once.

fastgate's answer: run only what a change reaches, give the machine one queue, and never let a check that did not run look green.

## What it does today

| Feature | What you get | Command |
|---|---|---|
| **Selection** | Only the targets a Git change reaches. Rust follows Cargo's package graph, so a leaf edit builds one package. Every choice is explained. | `fastgate plan`, `fastgate why` |
| **One gate** | Lint, typecheck, test and check, in order, under one machine grant: your uncommitted changes by default, `--delta main` for a branch, `--all` for everything. | `fastgate gate` |
| **One queue per machine** | Every run holds one CPU and memory lease, across all checkouts and projects, and waits its turn instead of crashing the others. Each target runs in its own systemd scope with swap off, so a build cannot take the machine down. | `fastgate queue`, `fastgate status --machine` |
| **Runners** | A built-in Rust runner: one process per test case, recent failures and the slowest cases first, as fast as nextest on fastgate's own suite. Runners for Go, pytest, Vitest, Jest, Bun, CMake with CTest, and .NET, each through the project's own tools. A command runner for everything else, which reads JUnit reports. A test that passes only on a retry fails as flaky. | `fastgate run`, `fastgate times` |
| **Lint and typecheck** | The best existing tool for each language, on what changed: rustfmt, Clippy, Oxlint, Oxfmt, Ruff, tsc, mypy and ty. | `fastgate lint`, `fastgate typecheck` |
| **Test databases** | One shared PostgreSQL server, and a fresh database copy for each test case, cleaned up afterwards. A Rust target asks for it with one line, `database = "<name>"`. Linux only. | `fastgate db`, `fastgate wrap-db` |
| **Verdict cache** | An unchanged project answers from its last pass, also in another worktree, after a branch switch or a revert, and any edit runs the tests it can reach again. tsc, mypy and ty run again only when a file they can read changed. Every input is checked again after the run, a pass that needed a retry is never stored, and about one run in a hundred runs a reused target fresh to check it. | `--no-cache`, `fastgate why` |
| **Never a false pass** | A check that could not run exits 3 and never counts as green. A lint or typecheck whose files change mid-check is refused, and a run whose inputs changed never stores a cached pass. A test case that was listed but never reported does not count as passed. | exit codes |
| **Built for agents** | Every command prints one JSON document with `--json`, backed by a published schema. Every error has a code, and `fastgate explain` says what to do next. `fastgate --skill` prints a guide for the agent. `fastgate drift` flags weakened tests and code that agents keep rewriting. | `--json`, `fastgate explain`, `fastgate drift` |
| **Disk guards** | A free-space floor, a per-run write cap, scratch space in RAM, and capped logs. | `fastgate run --write-cap` |
| **Live view** | The machine in your terminal: what runs, what failed and why, what is slow, what the disk takes and what to improve, in six colour themes. | `fastgate tui` |

## Roadmap

Planned, roughly in this order. None of it is built yet.

- **Benchmarks on public projects:** Rust and TypeScript repos measured with and without fastgate, with the numbers published here.
- **Prebuilt releases:** binaries on GitHub Releases, an installer and updates.
- **macOS and Windows** verified on real machines.
- **Faster cold builds** in a new worktree, through compiler caches.
- **A remote cache** shared across machines and CI, and **fast GitHub CI** with fastgate.
- **Runs on other machines** over SSH.
- **Checks in milliseconds:** a warm service per machine, and checks that start while the agent is still editing.
- **Test-level selection:** run only the test cases a change reaches. Today an edit in a Python, TypeScript or JavaScript project runs the whole target again.
- **A Unity runner.** Today Unity tests run through a command target.
- **Judging the tests:** find slow, oversized and fragile tests.
- **An AI review** of every change, beside the gate.
- **Plugins for coding agents** such as Claude Code, Codex and Grok.

## Install

There is no prebuilt release yet. Build fastgate from a checkout:

```sh
git clone https://github.com/sidhanthapoddar99/fastgate.git
cd fastgate/fastgate
cargo build --release --locked     # rustup installs the pinned Rust on first use
./target/release/fastgate --version
```

Put `target/release/fastgate` on your `PATH`.

fastgate needs:

- Linux with a user systemd manager, so that `systemd-run --user --scope` works, because every target runs in its own scope with swap off;
- Git, because selection reads the changes from it;
- your project's own tools on `PATH`, such as cargo, go, bun, uv and the linters.

## Quick start

```sh
cd your-project
fastgate init                    # write fastgate.toml from the project's manifests, and check it
git add fastgate.toml
fastgate run                     # run every test target
fastgate plan --changed main     # what your branch's changes would run, and why
fastgate gate                    # lint, typecheck, test and check your uncommitted changes
fastgate tui                     # watch the machine
```

A small `fastgate.toml` with a Rust target, a Bun target and a command of your own:

```toml
[target.core]
runner = "rust"
packages = ["core"]

[target.web]
runner = "bun"
cwd = "web"

[target.docs]
runner = "command"
command = ["sh", "scripts/check-docs.sh"]
```

[`skills/fastgate/templates/monorepo/`](skills/fastgate/templates/monorepo/fastgate.toml) shows what `init` does not write: lint and typecheck units, shared folders and ignored files.

## Documentation

- `fastgate help`, and `fastgate help <topic>`, explain every command and concept. `fastgate explain <code>` explains an error code.
- `fastgate --skill` prints the guide for coding agents. The same guide, with its references and templates, is in [`skills/fastgate/`](skills/fastgate/SKILL.md).
- [`fastgate/README.md`](fastgate/README.md) says how to build and test the program, and holds what the guide leaves out: platform support, disk and write limits, log limits and the crates it uses.
- `fastgate schema` prints the JSON Schema of every command's output.

## Develop fastgate

This repo runs every task through `ctl`, its project script. `ctl` runs on Linux or WSL, with Bash, util-linux, GNU coreutils, jq and git 2.38 or later.

```sh
mise trust && mise install          # the pinned tools
./ctl setup                         # .env from .env.template, storage folders, dependencies
./ctl worktree create <branch>      # a warm slot in .worktrees/; it prints the path to work in
./ctl test fastgate                 # the workspace's tests
./ctl gate                          # lint, typecheck, test and check over your change
./ctl merge <branch>                # set the version, gate the merged tree once, fast-forward main
```

`ctl --help` lists every verb. [`AGENTS.md`](AGENTS.md) is the brief for coding agents working on this repo.

```
fastgate/          the program: one Cargo workspace, one crate per job
skills/fastgate/   the agent guide, its references and config templates
scripts/           the workers behind ctl
```

fastgate keeps its state in `~/.fastgate`, in an embedded SQLite database.

## Licence

MIT. See [LICENSE](LICENSE).
