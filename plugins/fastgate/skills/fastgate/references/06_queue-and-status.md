# The queue, and what `fastgate status` shows

Run `fastgate queue` or `fastgate status --machine` from any folder. Project status requires a `fastgate.toml`. A fastgate run takes a share of threads and memory, called a lease, before it builds or tests. While the machine is full, the run waits its turn. There is one queue per user account, so your run may wait behind another agent's run in another repository.

## Why a run waits

A waiting run prints a line such as `run <id> waiting (place 1): it needs 1 thread and 0 are free`. This is normal, and the run starts by itself when its share is free. Do not kill it and start it again, because a new run goes to the back of the queue.

The queue shares CPU across runs. Once a run has started and the machine has a full sample, the queue can give idle CPU to another run. Until then it counts the whole grant. It keeps the full memory charge even when the run uses less. A run can also give back threads permanently as targets finish.

A suite that may take 10 s or more, or one fastgate has not measured yet, waits a moment rather than start on fewer than 2 threads, or a quarter of the most it could get when that is more. It waits at most a twentieth of its best recorded time, between 1 and 10 s, and then starts on what is free. A run alone on an idle machine never waits for this, and a run that will not wait starts on what is free at once.

| Command | Shows |
|---|---|
| `fastgate queue` | what runs and what waits, in every project, and who started each: an agent, you, CI or a script |
| `fastgate queue why <run>` | what a waiting run waits for, and behind which runs |
| `fastgate status --machine` | the queue, the load on CPU, memory and disks, recent runs, and what fastgate can use on this machine |
| `fastgate tui` | the same as a live view |

- The wait counts against the target's `timeout`. A run that is still waiting then ends with FG8011 and exit 3, because nothing started.
- fastgate starts no new work while a disk it writes to is almost full. Free some space then.
- Once a run has waited for 10 minutes, no newer run may pass it (`[reserve] starve-after` in the global config).

## How memory is asked for

fastgate decides by itself how much memory a run gets:

1. The first run asks for 4 GiB. With many threads it can get more, 2 GiB for each thread, up to 32 GiB.
2. Later runs ask for what earlier runs used.
3. A run that is stopped at its limit asks for twice as much the next time.

So when a run stops for memory (FG8024, FG8027), read the message and do what it says:

| The message says | Do this |
|---|---|
| the next run asks for at least `<size>` | run the same command again |
| the run already had about the most its limits allow | set `threads` on the target to a smaller number, or raise `[share] memory` in `fastgate.toml` |
| the machine was short of memory | wait until `fastgate queue` shows free memory, then run again |

## Limits for one project or target

| Key | Effect |
|---|---|
| `[share] cpu` and `[share] memory` | the most that all worktrees of this project may hold at once, such as `cpu = "50%"` or `memory = "32GiB"`. Without them, a project may use everything fastgate may use |
| `threads` on a `command` target | the most threads the command can receive. Ready commands can share a smaller grant. Read the assigned count from `FASTGATE_LEASE_THREADS` |
| `threads` on another test target | the most test threads. A run of pytest, Vitest, Jest or Bun targets alone reserves no more than its widest one may use. A target that builds first may reserve more, for its build |

fastgate fills in only `{junit}` and `{file}` in a command, so read the variable through a shell: `command = ["sh", "-c", "exec mytool --jobs \"$FASTGATE_LEASE_THREADS\""]`.

By default fastgate sets aside a quarter of the threads and the smaller of 8 GiB and a fifth of memory, subject to the memory floor. The reserve reduces the total budget once. Available memory must also cover outstanding grants, the new job and the live memory floor. `[reserve]` in the global `fastgate.toml` sets it. Change it only on the user's word, because it changes every project's runs.

## Run another command in the queue

`fastgate queue exec -- <command>` runs any command under a lease, with swap off. Use it for a project's own heavy steps, such as a build, so they wait their turn too.

```sh
fastgate queue exec --threads 1-4 --memory 8GiB -- make docs
```

- The default is 1 thread, and 1 GiB for each thread. Here `--memory` is a hard limit, so give more when the command stops for memory.
- `--no-wait` exits 3 instead of waiting.
- A range such as `1-4` may wait up to 1 s to start on 2 threads rather than 1, because nothing measured the command. With `--no-wait` it starts on what is free.
- The command finds its thread count in `CARGO_BUILD_JOBS`, `RUST_TEST_THREADS`, `CMAKE_BUILD_PARALLEL_LEVEL` and `CTEST_PARALLEL_LEVEL`.
- It exits 1 when the command exits with any other code than 0.
- `--estimate <key>` uses the peaks of earlier runs with the same key, so a command that asks for much and uses little waits less.

## End a run

`fastgate queue cancel <run>` ends a waiting or running run.

When systemd gives no answer for a run, the run keeps its share until fastgate has proved that nothing started. You need do nothing, because the next waiting run proves it. `fastgate queue` names such a run and the command that settles it now. When that cancel fails with FG8015, try it again later.

## `fastgate status`

`fastgate status` shows each target's last result in this worktree, with its start time, its filter, and how many paths changed since. Use it to see what is already proved before you run again.

`fastgate status --machine --disk` also measures each worktree's build folders. A part that could not be read says `unknown` and why, never 0.

`fastgate status --machine --json --activity <days>` (1, 7, 30 or 92) also adds up the kept commands of those days and as many before: runs, tests, time, processor and memory by hour, day, who started them and project, the numbers of the live view's Analytics page. Ask for it only when you need it, because on a busy store it is megabytes.
