# The queue, and what `fastgate status` shows

Every fastgate run on the machine, from every project and worktree, takes a lease on threads and memory before it builds or tests. While the machine is full, it waits its turn. New work also waits while a known output disk is below its floor. There is one queue per user account, so your run may wait behind another agent's run in another repository.

Before upgrading all worktrees to queue format v4, let the previous version’s runs finish. The new queue starts empty under `~/.fastgate-queue/v4/`. Both versions can otherwise admit work against the same machine budget.

## Why a run waits

A waiting run prints a line such as `run <id> waiting (place 1): it needs 1 threads and 0 are free`. That is normal: the run starts by itself when the lease fits. Do not kill it and start it again, because a new run goes to the back of the queue.

| Command | Shows |
|---|---|
| `fastgate queue` | what runs and what waits on the machine, in every project; it reads only |
| `fastgate queue why <run>` | what a waiting run waits for, and behind which runs |
| `fastgate status --machine` | the queue's leases and waiting runs, the machine's CPU, memory and pressure, fastgate's own share, recent runs and times, and what fastgate can use on this machine |
| `fastgate tui` | the same document as a live view that refreshes every second |

A part of `status --machine` that could not be read says `unknown` and why, never 0 or idle.

## Lanes

The edit lane reserves room for interactive work. Among measured jobs expected to finish within 30 seconds whose full ask fits the lane, the queue considers the shortest expected duration first. Once a foreground run reaches the wait bound, the oldest aged run goes first. When an aged run needs the machine to itself, the queue lets existing grants drain.

These jobs use the edit lane: `fastgate run` with `--filter`, the lint and typecheck rungs of `fastgate gate`, `fastgate lint`, `fastgate typecheck`, and `fastgate queue exec --edit`. A `fastgate run` without a filter and the gate's test and check rungs enter the suite lane. The queue can move a measured short suite request into the edit lane when its full resource request fits there.

## Controlling runs

| Command | Does |
|---|---|
| `fastgate queue hold <run>` | keeps a waiting run, or every run of a project, from starting |
| `fastgate queue release <run>` | lets a held run start again |
| `fastgate queue cancel <run>` | ends a waiting or running run, or every run of a project |
| `fastgate queue exec -- <command>` | runs any command under a lease: it waits for its share of the machine, then runs the command in a systemd user scope with swap off |

Hold, release or cancel only the runs you started. Ask the user before you touch another run, because it may belong to another agent's work.

`fastgate queue exec` is how a project's own heavy steps, such as `cargo clippy`, join the same queue. `--threads <n>` or a range such as `1-4` asks for threads, `--memory <size>` for memory (default 1 GiB per thread), `--edit` puts a short run in the edit lane, and `--no-wait` exits 3 instead of waiting. The lease's width reaches the command in `CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS`, `CMAKE_BUILD_PARALLEL_LEVEL` and `CTEST_PARALLEL_LEVEL`.

For repeated commands, `fastgate queue exec --estimate KEY` can size the memory limit from recorded peaks for the same checkout and requested width. Choose a stable key for comparable invocations. The first run uses the requested ceiling. If a later run is stopped at a lower estimated limit, the queue retries once at the declared ceiling after the first attempt retires.

## Sizing a project's runs

| Key | Effect |
|---|---|
| `[share]` with `cpu` and `memory` | the most of fastgate's machine budget all of this project's worktrees may hold at once; without it, a project may use the whole budget |
| `threads` on a command target | the exact CPU width the target reserves. The command reads it from `FASTGATE_LEASE_THREADS`. A command is a list of arguments, and fastgate fills in only `{junit}`, so read the variable through a shell: `command = ["sh", "-c", "exec bun test --parallel=\"$FASTGATE_LEASE_THREADS\""]` |
| `threads` on a Rust or Go target | the most test threads, or the ceiling on package and test parallelism |

The machine reserve, the part of the machine fastgate never takes, lives in the global `fastgate.toml` in the fastgate home. It changes every project's runs, so change it only on the user's word.

## `fastgate status`

Without `--machine`, `fastgate status` shows each target's last recorded result in this worktree: passed or failed, when it started, its filter, and how many paths changed since the recorded commit. Use it to see what is already proved on this checkout before you run again. `fastgate last` shows the latest run in full, with its log path.

`fastgate status --machine --disk` also measures each worktree's build folders, and `--pressure` adds the queue's recent memory-pressure samples.

In `fastgate status --machine` and the live Queue page, a waiting row shows the reason, the runs ahead in the current plan, and live grants using the named resource. Its expected duration appears when the queue has a measurement for the workload.
