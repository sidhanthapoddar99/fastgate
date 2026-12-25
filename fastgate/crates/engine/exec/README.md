# fastgate-exec

Starts and supervises the process trees of fastgate's producers: it launches them, captures their output within bounds, retires every process they leave, and owns their private scratch folders.

## Public API

| Module | What it gives |
|---|---|
| `process::capture` | `Session` (`new`, `under` an enclosing `Unit` or none, `run`, `run_checked`, `run_redirected_observed`), `Output`, `Failed`, `Sink`, `ObservedExit`, `ByteBudget`, `MAX_OUTPUT` and `GRACE`: run a producer and keep its complete output privately, up to a byte budget. Other systems use a portable version with the same names |
| `process::drain` (Linux) | `wait`, `capture`, `Drained`, `Limits`, `Termination` and `MonitorFailed`: read one child's output on two threads and its exit on a third, so one loop holds every deadline |
| `process::owned` | `install`, `launch`, `reap`, `children`, `stopping`, `block_launches`, `own_scratch`, `prepare_slice`, `release`, `StopReport`, `on_stop`, `at_stop` and `STOPPED_EXIT`: what a run owns, so Ctrl-C, a parent's timeout or a hang-up stops all of it |
| `isolation::systemd::scope` (Linux) | `RunSlice`, `Slice`, `SliceClaim`, `StartFailure`, `guard_env`, `leased_target_peak` and `io_available`: one transient systemd user slice per run with swap off, a slice per target and a scope per child |
| `isolation` | the one place that knows how a platform holds a process tree. `Backend` (`Systemd`, `Group`, and `Fake` in test builds; `host`, `kind`, `declared`, `create`, `membership`, `presence`; `spawn` on macOS and Windows), `Unit` (`enclosing_slice` with the limits read back from its lease's slice, `handle`, `applied`, `parallel`, `dir`, `evidence`, `target`, `part`, `census`, `stop`, `retire`, `seen`, `close`), `CreateFault`, `Claim`, `HoldEvidence` and `UnitCheck`; `spec` (`UnitSpec` with `run` and `swap_inherited`, `UnitName`, `Level`); `signal::Tree` (Linux), the members of a run's tree under either backend and the signal that reaches them; `poll`, `wait` and `wait_until`, `handle` (`Handle`, `Census`, `Retirement`, `Presence`, `Membership`) and `stop` (`StopPlan`, `StopEvent`, `StopReason`, `StopStep`, `StopSent`, `Illegal`), how a stop escalates, with one move function; `host`, the host's load, memory and pressure readings and what its backend declares; `types`, the CPU class and memory reading it takes and gives |
| `process::guard` | `Guard` (`from_env`, `parse`), `verify_no_swap` and the guard's diagnostics: whether children must run under the memory guard |
| `isolation::job` | the Windows backend, each unit a Job Object. On every platform: `query` (`JobQuery`, `Opened`), `presence` (`presence`, `Recorded`, `Deaths`, `GRACE`: whether a run Job still holds work, read from its launcher, its name and its session), `evidence` (`ViolationWatch`, `Ended`: which targets the run's commit cap acted on), `limits` (`weight`, `applied`, `declared`, `cpu_refusal`, `ReadBack`, and `commit_cap_clear`: a run Job's peak commit below its cap shows the cap refused nothing, because Windows counts a refused commit in the peak), `start` (`command_line`, `environment_block`, `merged`, `read_gate`, `RUN_JOB_ENV`, `GATE_LINE`), `run_job_name` and `is_run_job_name`. On Windows: `Driver`, `Plan`, `JobChild`, `Held` and `Running` (a tool started suspended in its Job), `spawn_job`, `holds` and `usage`, `run_job_cap_clear`, which reads a run Job's cap by its name, and a check suite against the real kernel |
| `isolation::darwin` | the macOS backend: a lease is a session its launcher leads, a target or a case a process group in it. On every platform, over the `ProcSource` seam (`/proc` on Linux for tests, libproc on macOS): `tracker` (`Tracker`, members by group, session and parent link, escapes flagged), `census` (`census`, `presence`, `seen`, `Leader`, `unread_record`: a held zombie leader counts as ended), `ledger` (`Ledger`, `read`, `read_for`, `name`: the members a launcher saw, beside its acknowledgement), `policer` (`Policer`, `victim`, `Sample`: the memory budget, killed on the first sample over it), `stop` (`polite`, `hard`, `refused`, `Kernel`: freeze, rescan, kill), `watch` (`Watch`: fork events, the 1 s scan, footprint samples and the ledger) and `group` (`Group`, one process group held until retired, which the macOS supervisor and native cases use). On macOS: `Driver`, `Held` and `Running`, kqueue fork events, `Unit::keep_ledger` and `spawn_group`, and a check suite against the real kernel |
| `isolation::group::tree` (Linux) | `become_subreaper`, `with_parallel_children`, `sample_writes`, `no_children`, `kill_all`: a target's tree when the guard is off and no cgroup holds it |
| `isolation::group::retire`, `isolation::group::reaper`, `isolation::group::members` (Linux) | `tree`, which retires a producer's process tree and keeps its faults; `Reaper`, the background wait for children adopted from a descendant; `members`, `within`, `in_group_tree`, `signal`, `signal_descendants`, `anchors`, `anchor_alive` and `has_live_members`, the members of a launcher's process group |
| `isolation::group::asking`, `isolation::signal` (Linux) | `Asked`, which asks each process of a tree to end once, parents first, and leaves to another fastgate what that one started; `Tree`, a run's tree as its launcher signals it |
| `isolation::systemd::retire` (Linux) | `slice` and `slice_reaping`, which retire a producer's slice and keep its faults |
| `isolation::systemd::lease` (Linux) | `Slice`, `SliceOwnership`, `HeldUnit`, `MemoryHigh`, `CapBaseline`, `FailedScope`, `LauncherOom`, `SliceMemory`, `description`, `verify_memory_cap`, `applied`, `read_back` with `Asked`, `weight`, `EDIT_WEIGHT` and `SUITE_WEIGHT`: a queue lease's systemd slice, how it is made, owned, pinned and retired, and the OOM and memory evidence read from it. The `test-lease` feature adds `testing`, its hooks for the queue's tests |
| `isolation::systemd::members`, `membership`, `memory_sample` (Linux) | the processes in a slice's cgroup tree; proof that a process sits in a pinned cgroup; memory samples of a cgroup with the reclaimable cache taken off |
| `process::native_case` | `run`, `Request`, `Finished`, `verify_allocation` and `dispatch`: one native test case inside a verified allocation. |
| `process::writes` | `Window`, `Reading`, `Usage`, `cgroup_bytes` and `sampling_available`: the kernel's write charges for a cgroup or the processes a supervisor reaps |
| `process` | `Retire` (`Clean`, `Killed`, `Unknown`), `RETIREMENT_GRACE`, `retirement_grace` and `stop_grace`: how a process tree ended, the shared retirement and polite-stop grace, and what a stop gives the levels of fastgate below it |
| `scratch` | `Scratch` (`start`, `path`, `staging`, `producer`, `retain_for_recovery`, `sweep_only`) and `SharedOutputLock`: a run's private, locked scratch folder. Other systems use a portable version |
| `isolation::systemd::cgroup` (Linux) | `verify_id`, `unlinked`, `retirement_file`, `retirement_file_now`, `dir`, `own`, `of_process`, `ROOT`, `usage` (a cgroup's memory and CPU `Usage`), and `manager` (reach the user systemd manager), `transient` (what a failed start of a transient unit proves) and `unlink` (prove a cgroup was collected) |
| `isolation::systemd::client` (Linux) | `run`, `run_until`, `spawn`, `stop`, `property`, `RunError`, `Capture` and `default_deadline`: a user-manager client held to one deadline |
| `supervisor` (macOS, Windows) | `Tree`, `Identity`, `Usage`, `Retirement`, `command`, `enter` and `dispatch`: portable supervision of a command and its descendants; on macOS a thin layer over `isolation::darwin::group` |
| `capabilities` | `Declared` (`linux`, `lease`, `job`, `darwin`), `Applied`, `Limit`, `Probed`, `Enforcement`, `PeakKind`, `Kind` and the rest of the model; `plan` with `Asked` and `Refusal`, the one rule that refuses a request before admission; `Evidence`, what a unit showed about how it held and ended its work. |
| `deadline`, `io_pool` | `MonotonicDeadline`; `IoPool`, bounded waits for filesystem calls that can stall in the kernel |

The `test-isolation` feature adds `isolation::fake`, a backend that runs real processes under any platform's declared profile (`linux-systemd`, `linux-group`, `windows`, `macos`) with chosen faults, picked by `FG_TEST_ISOLATION=fake:<profile>[,<fault>…]` in `Backend::host`. A fake unit keeps what its imitated OS reports in a private folder per unit under the temporary folder, so every process reads the same unit: the limits it read back, a ledger of the processes seen in it and a mark when its maker heard no reply. Only test builds turn it on, and a test fails any shipped build that turns on any `test-…` feature, followed through every crate's defaults and dependency features. This crate's own tests always have it, and `isolation::contract` runs the invariants every backend must keep against the fake profiles and the real Linux backends, each case in its own child process.

The `test-scratch` feature makes scratch come from the `FG_TEST_RUNTIME` fixture folder, never the account's own. Every crate that uses this one turns it on for its tests.

## Depends on

- `fastgate-base`, for the register of direct children every spawn joins, `/proc` stat fields, file locks, the `PATH` lookup, the credential-path check, hex and the `FASTGATE_*` variable names.
- `fastgate-diag`, because a scratch folder that cannot start, a missing memory guard and a broken floor are `Diagnostic`s with run and queue codes.
- `serde` and `serde_json`, for the scratch and slice claim files and the retirement records.
- `tempfile`, for a producer's own temporary folder under scratch, and the portable link's report file and event folder.
- `rustix`, `nix`, `libc` and `signal-hook` (Unix), for pidfds, process groups, signals, no-follow opens, folder locks and the native link's memfds and abstract sockets; `sha2` (Linux) for unit names.
- `libproc` (macOS), for the darwin backend's process reads, footprints and usage records; and `winsafe`, `firehazard` and `getrandom` (Windows), for each system's supervisor and for the Windows `job` backend, whose Job Objects, start attributes and session reads all go through firehazard's safe calls.

## Tests

Unit tests sit beside the code in each module. The integration tests are Linux only and share one harness, `tests/main.rs` (`capture_fallback`, `reaper`, `waited_writes`). Run them with `fastgate run machine` from the repo root, or from `fastgate`:

```sh
cargo test -p fastgate-exec   # under the repository's memory guard, which AGENTS.md names
```

One scope test starts a swap-off slice through the real user bus, so it needs a login session's systemd manager. It returns early when `FASTGATE_GUARD=off`.
