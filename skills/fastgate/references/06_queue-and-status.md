# The queue, and what `fastgate status` shows

Every fastgate run on the machine, from every project and worktree, takes a lease on threads and memory before it builds or tests. While the machine is full, it waits its turn. Fastgate refuses new work if a known output disk remains below its floor after any configured reclamation. There is one queue per user account, so your run may wait behind another agent's run in another repository.

Before upgrading all worktrees to queue format v5, let the previous version’s runs finish. The new queue starts empty under `~/.fastgate-queue/v5/`. Both versions can otherwise admit work against the same machine budget.

## Why a run waits

A waiting run prints a line such as `run <id> waiting (place 1): it needs 1 threads and 0 are free`. That is normal: the run starts by itself when the lease fits. Do not kill it and start it again, because a new run goes to the back of the queue.

| Command | Shows |
|---|---|
| `fastgate queue` | what runs and what waits on the machine, in every project; it reads only |
| `fastgate queue why <run>` | what a waiting run waits for, and behind which runs |
| `fastgate status --machine` | the queue's leases and waiting runs, the machine's CPU, memory and pressure, fastgate's own share, recent runs and times, what each kept command cost and why it failed, what the disks took each day, and what fastgate can use on this machine |
| `fastgate tui` | the same document as a live view that refreshes every second |

A part of `status --machine` that could not be read says `unknown` and why, never 0 or idle.

## Admission order

Interactive work can go ahead of newer eligible requests. Once a request reaches the wait bound, the queue considers aged requests first in arrival order.

## Controlling runs

| Command | Does |
|---|---|
| `fastgate queue cancel <run>` | ends a waiting or running run, or every run of a project |
| `fastgate queue exec -- <command>` | runs any command under a lease: it waits for its share of the machine, then runs the command in a systemd user scope with swap off |

Cancel only the runs you started. Ask the user before you touch another run, because it may belong to another agent's work.

When systemd refuses to start a run, the run ends with systemd's reason and its threads are free at once. When systemd never answered, the run's threads stay held until fastgate proves that nothing of it started. The next run that waits proves it by itself, so you need to do nothing. `fastgate queue` names a run in that state and the `fastgate queue cancel <run>` that settles it now. FG8015 from that cancel names what is not settled yet, such as a request to systemd that has not ended or a launch systemd still has queued, so try it again later.

`fastgate queue exec` is how a project's own heavy steps, such as `cargo clippy`, join the same queue. `--threads <n>` or a range such as `1-4` asks for threads, `--memory <size>` for memory (default 1 GiB per thread), `--edit` asks for interactive priority, and `--no-wait` exits 3 instead of waiting. The lease's width reaches the command in `CARGO_BUILD_JOBS`, `RUST_TEST_THREADS`, `CMAKE_BUILD_PARALLEL_LEVEL` and `CTEST_PARALLEL_LEVEL`.

For repeated commands, `fastgate queue exec --estimate KEY` uses recorded peaks from the same checkout and width to estimate memory for admission. Choose a stable key for comparable invocations. Every run keeps its declared memory limit.

## Sizing a project's runs

| Key | Effect |
|---|---|
| `[share]` with `cpu` and `memory` | the most of fastgate's machine budget all of this project's worktrees may hold at once; without it, a project may use the whole budget |
| `threads` on a command target | the exact CPU width the target reserves. The command reads it from `FASTGATE_LEASE_THREADS`. A command is a list of arguments, and fastgate fills in only `{junit}`, so read the variable through a shell: `command = ["sh", "-c", "exec bun test --parallel=\"$FASTGATE_LEASE_THREADS\""]` |
| `threads` on a Rust or Go target | the most test threads, or the ceiling on package and test parallelism, which Go gets as `GOMAXPROCS` |

The machine reserve, the part of the machine fastgate never takes, lives in the global `fastgate.toml` in the fastgate home. It changes every project's runs, so change it only on the user's word.

## `fastgate status`

Without `--machine`, `fastgate status` shows each target's last recorded result in this worktree: passed or failed, when it started, its filter, and how many paths changed since the recorded commit. Use it to see what is already proved on this checkout before you run again. `fastgate last` shows the latest run in full, with its log path.

`fastgate status --machine --disk` also measures each worktree's build folders.

In `fastgate status --machine` and the live Now page, a waiting row shows the reason, the runs ahead in the current plan, and live grants using the named resource. Its expected duration appears when the queue has a measurement for the workload.
