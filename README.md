# fast-gate

Fast tests and builds for every project. One Rust tool that selects, builds, tests and caches for Rust, TypeScript, Python, Go, and C and C++, with test databases. A project's `ctl gate` calls it.

Status: design done; the repo skeleton is in place and the commands come in later stages. The plan, the design and its reviews are in the tracker under [`docs/data/issues/`](docs/data/issues/), which lives in the maintainer's checkout and is not committed yet.

## Prerequisites
- `mise trust` — once per clone: mise reads no `.mise.toml` with an `[env]` block until it is trusted, and the trust covers the worktree slots
- `mise install` — installs every toolchain pinned in `.mise.toml`
- `ctl setup` — creates `.env` from `.env.template`, creates the configured data/log/backup directories, installs and activates tools, fetches the Cargo dependencies
- `ctl setup env` — only `.env` and the storage directories under `BASE_DIR`; installs nothing

## Quick start with ctl
- `ctl worktree create <name>` — puts branch `<name>` in a warm slot, `.worktrees/slot-<n>`, and prints that path; work there
- `ctl test fast-gate` — the program's test suite
- `ctl gate` — the ladder over what the uncommitted changes reach (`--delta <base>` once work is committed); green here is the only definition of green
- `ctl merge <branch>` — land a branch: set the version, run one gate on the merged tree, fast-forward the default branch
- `ctl worktree remove <name>` — frees the slot once the branch is merged

## Commands
| Verb | Does |
|---|---|
| `ctl test [app…]` · `ctl gate [static\|dynamic] [--changed\|--delta <base>\|--all] [--dry-run] [-q]` | suites, or the ladder over what changed, or half of it |
| `ctl setup` · `ctl setup env` · `ctl check` · `ctl status` | create env files and deps · only `.env` and storage dirs · the repo contract · the doctor |
| `ctl worktree create\|list\|remove\|trim` | named worktrees in `.worktrees/` on a pool of warm slots |
| `ctl merge <branch>` · `ctl release status` | land a branch · what the release workflows would publish |

`ctl --help` is the full list and is always current; this table is a summary.

## Manual, without ctl
`apps/fast-gate/README.md` shows how to build, run and test the program from its own folder with plain `cargo`.

## CTL requirements

Host process supervision requires Linux or WSL, Bash, `/proc`, util-linux (`setsid`, `flock`, `taskset`) and GNU coreutils, and `jq`. `ctl gate` caps its memory with `systemd-run --user` when it is available, and `ctl worktree` needs git 2.38 or later. `ctl setup` activates declared mise tools before dependency commands.

`DATA_DIR`, `LOGS_DIR` and `BACKUP_DIR` derive from `BASE_DIR` in `.env`: `.` keeps them in the repo, and an absolute path moves all three.

## Stack
| Area | Pick |
|---|---|
| Language | Rust 1.100.1 (clippy, rustfmt) |
| Argument parser | clap 4.6.10 |
| Test runner | cargo-nextest 0.9.152 |
| Dev | mise · jq 1.8.2 |

## Documentation
`docs/` is the agent-ks tracker: the plan, the design and its reviews. It is not committed to this repo yet.

### Command CPU width

Set a command target's `threads` to a positive integer to request that many
CPUs. The queue applies the machine reserve and project and checkout caps.
Without `threads`, a lone or serial run still takes the available share,
and each command in a parallel graph requests one CPU. This Web Workspace
target requests three CPUs.

```toml
[target.web-workspace]
runner = "command"
command = ["./ctl", "test", "web-workspace"]
threads = 3
```

The queue supplies `FASTGATE_LEASE_THREADS` from the verified lease. Set
`threads` to limit the value this command sees even when a serial or nested
run shares a wider lease. The queue supplies the same width to
`CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS`, `RUST_TEST_THREADS`,
`CMAKE_BUILD_PARALLEL_LEVEL` and `CTEST_PARALLEL_LEVEL` unless the target
sets a value explicitly. Targets and prepare steps reserve environment names
beginning with `FASTGATE_LEASE` for the queue. A nested run refuses a command
that needs more CPUs than its enclosing lease holds. The command can size its own workers
with `bun test --isolate --parallel="$FASTGATE_LEASE_THREADS"`. With a
strict target environment, list the variable in `audit.environment`.
A command with its own job starts with the standard cold memory request. Recent
passing runs at the same width and tool-width settings can raise that request
within the existing admission caps. Shared serial and enclosing leases keep
their own memory budgets.

### Command result cache configuration

For a whole command target with a checkout-relative executable, opt in with
`project.deterministic-apart-from-traced-inputs = true` and a positive
`project.result-cache-clock-ttl`. Set `strict = true` and an explicit
`environment` list under `[target.<name>.audit]`. The command then receives
its `[target.<name>.env]` values plus only the named inherited variables.
The same environment applies when running with `--no-cache`, when a saved
pass cannot be reused, and during sealed recording. Generated values such
as `FASTGATE_RUN_DIR` are supplied only when named. A command that requests
a per-run value cannot reuse a saved pass.

## Lock files
`apps/fast-gate/Cargo.lock` is committed, because the program is a binary and its builds must be repeatable.

## Layout
```
apps/      fast-gate/  the program: a Cargo workspace, crates/{cli,diag,config,git,select,home}
scripts/   ctl workers
data/      DATA_DIR: runtime data. gitignored
logs/      LOGS_DIR: logs, process records, backups. gitignored
.env.template   the grouped env contract (committed); ctl setup creates the ignored root .env
```

## Architecture
One program, `fast-gate`, built from one Cargo workspace with one crate per job: `cli` is the binary, `diag` the error type, `config` the typed config, `git` the git reads, `select` the pure selection, and `home` the `~/.fastgate` state folder. It runs no server and needs no database.

## License
Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your option.
