# fastgate-exec

Starts and supervises the process trees of fastgate's producers: it launches them, captures their output within bounds, retires every process they leave, and owns their private scratch folders.

## Public API

| Module | What it gives |
|---|---|
| `process::capture` | `Session` (`new`, `under`, `in_lease_tree`, `run`, `run_checked`, `run_redirected_observed`), `Output`, `Failed`, `ObservedExit`, `capture_case`, `RawOutput`, `ByteBudget`, `MAX_OUTPUT`, `OutputPipes` and `GRACE`: run a producer and keep its complete output privately, up to a byte budget. Other systems use a portable version with the same names |
| `process::drain` (Linux) | `wait`, `capture`, `Drained`, `Limits`, `Termination` and `MonitorFailed`: read one child's output on two threads and its exit on a third, so one loop holds every deadline |
| `process::owned` | `install`, `launch`, `reap`, `children`, `stopping`, `block_launches`, `own_scratch`, `prepare_slice`, `release`, `StopReport`, `on_stop` and `STOPPED_EXIT`: what a run owns, so Ctrl-C, a parent's timeout or a hang-up stops all of it |
| `isolation::systemd::scope` (Linux) | `RunSlice`, `Slice`, `SliceClaim`, `StartFailure`, `start_prefix`, `start_isolated_prefix`, `guard_env`, `leased_target_peak`, `io_available` and `REFUSED_EXIT`: one transient systemd user slice per run with swap off, a slice per target and a scope per child |
| `isolation` | the one place that knows how a platform holds a process tree. `Backend` (`Systemd`, `Group`; `kind`, `create`), `Unit` (`enclosing_slice`, `handle`, `applied`, `parallel`, `dir`, `evidence`, `target`, `part`, `close`), `CreateFault`, `Claim`, `HoldEvidence` and `UnitCheck`; `spec` (`UnitSpec`, `UnitName`, `Level`), `handle` (`Handle`, `Census`, `Retirement`), `phase` (`UnitPhase`, `UnitEvent`, `Illegal`) and `stop` (`StopPlan`, `StopEvent`, `StopReason`, `StopStep`, `StopSent`), each machine with one move function; `host`, the host's load, memory and pressure readings and what its backend declares; `types`, the CPU class and memory reading it takes and gives |
| `process::guard` | `Guard` (`from_env`, `parse`), `verify_no_swap` and the guard's diagnostics: whether children must run under the memory guard |
| `isolation::group::tree` (Linux) | `become_subreaper`, `with_parallel_children`, `sample_writes`, `no_children`, `kill_all`: a target's tree when the guard is off and no cgroup holds it |
| `isolation::group::retire`, `isolation::group::reaper` (Linux) | `slice`, `slice_reaping` and `tree`, which retire a producer and keep its faults; `Reaper`, the background wait for children adopted from a descendant |
| `process::native_case` | `run`, `Request`, `Finished`, `verify_allocation` and `dispatch`: one native test case inside a verified allocation |
| `process::writes` | `Window`, `Reading`, `Usage`, `cgroup_bytes` and `sampling_available`: the kernel's write charges for a cgroup or the processes a supervisor reaps |
| `process` | `Retire` (`Clean`, `Killed`, `Unknown`): how a process tree ended |
| `scratch` | `Scratch` (`start`, `path`, `staging`, `producer`, `retain_for_recovery`, `sweep_only`) and `SharedOutputLock`: a run's private, locked scratch folder. Other systems use a portable version |
| `isolation::systemd::cgroup` (Linux) | `verify_id`, `unlinked`, `retirement_file`, `ROOT`, and `manager` (reach the user systemd manager), `transient` (start a transient unit through `busctl --user`) and `unlink` (prove a cgroup was collected) |
| `isolation::systemd::client` (Linux) | `run`, `run_until`, `run_tracked_until`, `spawn`, `stop`, `properties`, `property`, `RunError`, `Capture` and `DEFAULT_BUDGET`: a user-manager client held to one deadline |
| `supervisor` (macOS, Windows) | `Tree`, `Identity`, `Usage`, `Retirement`, `command`, `enter` and `dispatch`: portable supervision of a command and its descendants |
| `capabilities` | `Capabilities`, `Allocation`, `AggregateMemoryCap`, `RetirementProof` and `for_allocation`: what each backend guarantees before a workload starts |
| `deadline`, `io_pool`, `affinity` | `MonotonicDeadline`; `IoPool`, bounded waits for filesystem calls that can stall in the kernel; `within` and `set_lane`, which limit CPU affinity on Linux |

The `test-scratch` feature makes scratch come from the `FG_TEST_RUNTIME` fixture folder, never the account's own. Every crate that uses this one turns it on for its tests.

## Depends on

- `fastgate-base`, for the register of direct children every spawn joins, `/proc` stat fields, file locks, the `PATH` lookup, the credential-path check, hex and the `FASTGATE_*` variable names.
- `fastgate-diag`, because a scratch folder that cannot start, a missing memory guard and a broken floor are `Diagnostic`s with run and queue codes.
- `serde` and `serde_json`, for the scratch and slice claim files and the retirement records.
- `tempfile`, for a producer's own temporary folder under scratch.
- `rustix`, `nix`, `libc` and `signal-hook` (Unix), for pidfds, process groups, signals, no-follow opens and folder locks; `sha2` (Linux) for unit names.
- `libproc` (macOS) and `winsafe`, `firehazard` and `getrandom` (Windows), for each system's supervisor. `abistr` is listed for Windows, but no code uses it now.

## Tests

Unit tests sit beside the code in each module. The integration tests are Linux only and share one harness, `tests/main.rs` (`capture_fallback`, `reaper`, `waited_writes`). Run them with `./ctl test fastgate`, or from `apps/fastgate`:

```sh
../../scripts/common/memory-scope.sh -- cargo test -p fastgate-exec
```

One scope test starts a swap-off slice through the real user bus, so it needs a login session's systemd manager. It returns early when `FASTGATE_GUARD=off`.
