# fastgate-queue

One queue for the whole machine: every fastgate run takes a lease on CPU threads and memory before it builds or tests, and waits its turn while the machine is full, so the reserve the global config sets stays free.

There is no daemon. A waiting run holds a locked ticket, and a running run holds a locked lease, with its command in a systemd slice of its own. A waiter takes the admission lock, reads every live lease and ticket, and runs the pure plan of `fastgate-schedule`. The kernel drops a lock when its holder exits and empties a slice when its last process does, so a crash frees its share with no clean-up step.

The Linux modules below read cgroups, `/proc` and pidfds. On macOS and Windows a `portable` backend gives the same module names with advisory admission over the same scheduler.

## Public API

| Module | What it gives |
|---|---|
| `admit` | `Queue` (`new`, `admit`, `admit_observed`, `enclosing`, `enclosing_for_run`, `disk_policy`), `plan` and `budget_line`: take a lease now if the plan grants one, else wait with a ticket until it does. `enclosing_for_run(true)` gives a worker the lease it runs inside on every platform: on Linux the one its slice proves, elsewhere the one its supervisor named, once the worker proves it is that run's supervised root |
| `lease` | `Lease`: a granted lease as its holder sees it, with its threads, memory, wait, registration, `env` for its tools, the work and capture checks, and `release` |
| `launch` | `Launch`, `Started`, `Ended`, `Finished`, `Interrupt`, `LAUNCHER`, `GRACE`, `FALLBACK_WARNING`, `launcher`, `HandoffWait`, `Watch`, `StartWait`, `TempUsage`, `staging_logs` and `WRITE_CAP_EXCEEDED`: start a run's command through `fastgate __launch`, which stays its parent, keeps the floor and ends the tree on a cancel |
| `store` | `Store` (`open`, `existing`, `at`, `split`, `root`, `state`, `checkout_roots`, the lease and ticket paths), `RunState`, `CpuWindow`, `Scan`, `Liveness`, `liveness`, `Damaged`, `LeaseFile`, `TicketFile`, `Admission`, `LaunchRecord`, `Stage`, `Presence`, `GENERATION` and `boot_id`: the queue's files under `.fastgate/queue/v5/` in the account's home |
| `steer` | `Queue::cancel` and `Queue::cancel_project`, with `Cancelled` and `Reached`: mark a run cancelled against its registration, never by a process name |
| `view` | `Snapshot`, `Running`, `Waiting`, `Containment`, and `Queue::snapshot` and `Queue::glimpse`: what `fastgate queue` shows, read without changing anything |
| `tree` | `TreeState` and `Store::tree`: whether a run's process tree has exited, for anything that reclaims what a run left |
| `history` | `WorkloadHistory`, `Measured`, `MeasuredRun`, `Estimate`, `estimate` and `KEEP`: recent peaks, wall times and memory stops per project, target and class, which size a run's memory ask and its expected length |
| `sizing` | `Queue::size_first`, `Queue::size_from_history` and `Queue::most_memory`: what a run nothing has measured asks for, what its recent runs make it ask for, and the most it may have |
| `machine` | `probe`, `swap`, `busy_threads`, `own_threads`, `cpu_ticks`, `pressure`, `usage`, `CpuTicks`, and the `cgroup` and `procs` submodules: the host's live threads, memory, load, pressure and the cgroup limits above a process. A launch's group witness stays here, because it lives in the queue's store |
| `scope` | `available` and `state`: whether this user's manager can make the lease slices that `fastgate-exec`'s `isolation::systemd::lease` makes and retires |
| `disk` | `DiskProbes`, `Space`, `blocked` and `needs_reclamation`: admission on the filesystems that receive a run's outputs |
| `run_table` | `Turns`, the table of one run, which every process of the run changes under one file lock: who holds a thread, who holds memory, and who has the run's one build turn. `Grant` is what a build or a launch holds until its processes are shown gone, `Line` a build that waits, and `Suite` what a suite of another runner takes. With `Turns::processes` a suite that starts its processes one by one gives slots back and gets others while it runs. `Feed` is how a build tool hears of its jobs while it runs, which its language fills. The rules are in `fastgate-schedule` |
| `builds` | `Cache`, `Budget`, `Holding`, `Inventory`, `inventory`, `memory_room` and `Lease::ram_cache`: native build targets and private recipe folders in the queue's RAM cache |

`Queue`, `Lease`, `Store`, `RunState`, `CpuWindow`, `Launch`, `Started`, `Ended`, `Finished`, `Cancelled`, `Reached`, `TreeState`, `Snapshot`, `DiskProbes`, `Probe` and `FIXED_QUEUE_CAPACITY_ENV` are also at the crate root, and `LAUNCHER` is on Linux. `Probe` says where a request reads the machine: the live host, or fixed numbers a test sets.

The `test-queue` feature keeps a test build's queue in the fixture runtime and turns on `Limits::test_defaults`. The `test-machine` feature lets a test fix the machine's numbers.

## Depends on

- `fastgate-schedule`, for the ticket and lease records, the limits and budget, the plan every waiter runs, and the rules of a run's table.
- `fastgate-base`, for the run ID, file locks, atomic writes, the clock, `Amount`, the byte formatter and the `FASTGATE_*` variable names.
- `fastgate-diag`, because every queue failure is a `Diagnostic` with a queue code.
- `fastgate-exec`, for the monotonic deadline, the capture grace and the whole of process isolation: the lease slice and its evidence, cgroup membership and memory samples, a tree's members and the signals that reach them. Its `test-lease` feature opens the lease slice's test hooks to this crate's tests.
- `fastgate-store`, for the home and its areas and for project IDs.
- `serde` and `serde_json`, because tickets, leases, launch records, history files, a run's table and the snapshot are JSON.
- `sha2` (Linux), for the identity of each checkout, recipe block and folder in the RAM cache.
- `tempfile`, for staged files and the tests' folders.
- `rustix` (Linux), for owned descriptors, file status, the effective user, pidfds and process groups, and `signal-hook` (Linux), for the signals a waiter and a launcher catch.
- `sysinfo` (not Linux), for the host's memory, disks and uptime.
- `nix` and `signal-hook` (macOS), for the account's home from the password database, the store's owner checks and the signals; `ctrlc` and `dirs-sys` (Windows), for Ctrl-C and the local app-data folder.

## Tests

Unit tests sit beside the code, such as `src/launch/tests/`, `src/store/memory/tests.rs` and `src/scope/tests.rs`, which checks how launch records and orphan recovery read a lease slice that systemd replaced or restarted. The integration tests in `tests/` run on Linux only, with real cgroups, process groups and launcher receipts: `bounds.rs`, `budget.rs`, `liveness.rs`, and `processes/`, where the test binary starts itself again as several worktrees' runs.

Run them with `fastgate run machine` from the repo root, or by hand from `fastgate` with `cargo test -p fastgate-queue` under the repository's memory guard, which `AGENTS.md` names.
