# The queue, and what `fastgate status` shows

Every fastgate run on the machine, from every project and worktree, takes a lease on threads and memory before it builds or tests. While the machine is full, it waits its turn. New work also waits while a known output disk is below its floor. There is one queue per user account, so your run may wait behind another agent's run in another repository.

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

These jobs use the edit lane: `fastgate run` with `--filter`, the lint and typecheck rungs of `fastgate gate`, `fastgate lint`, `fastgate typecheck`, and `fastgate queue exec --edit`. A `fastgate run` without a filter and the gate's test and check rungs enter the suite lane. The queue can move a measured short suite request into the edit lane when its full resource request fits there. Optional idle pre-gating uses the speculative lane.

## Idle pre-gating

Pre-gating is off by default. With the user's approval, add the absolute checkout paths to the global `fastgate.toml` in the fastgate home.

```toml
[pregate]
enabled = true
checkouts = ["/path/to/checkout"]
```

Start the service in a user scope from the same tool environment as your gates.

```sh
systemd-run --user --scope --unit=fastgate-pregate "$(command -v fastgate)" pregate serve
```

Use `fastgate pregate status` to read its state. Stop it with `systemctl --user stop fastgate-pregate.scope`. Set `enabled = false` to turn off pre-gating.

The service needs at least 8 effective CPUs and 16 GiB of memory. It watches tracked files in the listed checkouts and waits 2.5 seconds after an edit. When the queue is idle, it can prepare passes for selected native lint, format and typecheck units and affected files of eligible per-file test targets with tree reuse enabled. Hooks, database work and whole test suites are outside this service.

Another edit cancels that checkout's in-flight work. Foreground work retires the speculative scope before proceeding. Clippy uses the same Cargo target and pass recipe in both lanes. The foreground gate validates each pass through its normal lookup and remains responsible for the verdict. The queue and live view identify speculative work, and Insights show its CPU use and foreground hits.

## Controlling runs

| Command | Does |
|---|---|
| `fastgate queue hold <run>` | keeps a waiting run, or every run of a project, from starting |
| `fastgate queue release <run>` | lets a held run start again |
| `fastgate queue cancel <run>` | ends a waiting or running run, or every run of a project |
| `fastgate queue exec -- <command>` | runs any command under a lease: it waits for its share of the machine, then runs the command in a systemd user scope with swap off |

Hold, release or cancel only the runs you started. Ask the user before you touch another run, because it may belong to another agent's work.

`fastgate queue exec` is how a project's own heavy steps, such as `cargo clippy`, join the same queue. `--threads <n>` or a range such as `1-4` asks for threads, `--memory <size>` for memory (default 1 GiB per thread), `--edit` puts a short run in the edit lane, and `--no-wait` exits 3 instead of waiting. The lease's width reaches the command in `CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS`, `CMAKE_BUILD_PARALLEL_LEVEL` and `CTEST_PARALLEL_LEVEL`.

In the fastgate repo, use `./ctl gate-queue run --short -- cargo fmt --check` for a quick guarded command. `--short` requests one thread and 512 MiB by default. `--threads N` and `--memory SIZE` override those defaults or set limits on an ordinary `run`. The queue records the request and enforces the memory limit with swap disabled.

Add `--estimate KEY` to `fastgate queue exec` or use a compatible pin with `ctl gate-queue run`. The first run uses the requested ceiling. On later runs, the queue adds headroom to recent peaks and caps the result at the ceiling. The estimate uses measurements from the same checkout and requested width. Choose a stable key for comparable invocations, such as `fmt-check`. When the kernel proves a reduced memory cap was reached, the queue retires the attempt and tries once at the declared ceiling. It uses the retry for the verdict and measures a successful retry. CTL keeps the failed attempt’s receipt separate from the retry’s staged passes. `ctl gate-queue trial PIN THREADS MEMORY_MIB` takes the same options to exercise a staged pin.

With a compatible active pin, CTL enrolls its test, parity, lint and typecheck workers when result reuse is off. A full gate enrolls when requested with `--all --rerun`. Each worker learns from admissions with matching arguments and worker limits. Compile-capable workers start at the declared ceiling until they have a successful measurement at the requested width. They retain the highest measured peak as a floor, independently of the window of recent runs. Older CTL wrappers use the declared ceiling because they cannot keep two attempts separate.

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

## Land a branch

Run `fastgate land <branch>` or `ctl merge <branch>` on a clean local branch in an idle worktree. The queue reports the ID after checking the branch against the current default branch and the earlier queued landings. Use `--wait` for the landing verdict or `fastgate land --wait-for <id> --json` to read it later. A red gate exits 1. A gate that could not run exits 3. Both leave the default branch untouched.

Use `fastgate land <branch> --prepare --wait` to check an exact candidate ahead of landing. A later landing can use that evidence if its tree, base, checkout and settings still match. The landing's suite requests at least eight threads, up to the profile's ceiling.

After a fast-forward the background job checks the newest commit in its group. It runs the checked project's default and affected test targets in full, including their preparation steps. Opt-in test targets run only by name. Postsubmit disables pass reuse and build seeding. Fastgate's own plan includes workspace tests and doctests, gate-queue fixtures and Studio parity. Postsubmit uses the preemptible lane below foreground work. `FASTGATE_POSTSUBMIT_WINDOW` sets the minimum interval between starts and defaults to `20m`. A preempted attempt reports could-not-run and retries the same head in a later window.

Use `fastgate land --wait-for <id> --postsubmit --json` for the group's result and log. You can also add `--postsubmit` to `fastgate land <branch> --wait`. If exact case replay identifies the same landing for every failure, the worker verifies a revert and adds it to local history, preserving later changes. A failure with only a whole-target verdict blocks advancement and needs a human decision. `fastgate land status --json` reports the most recent postsubmit-green commit in `pushable` and the retained receipts. The queue never pushes.
