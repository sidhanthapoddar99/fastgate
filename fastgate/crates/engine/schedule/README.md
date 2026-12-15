# fastgate-schedule

Holds the queue's scheduling rules as pure functions over data: the ticket and lease records, the budget a reserve leaves, and the plan that says which waiting runs start now and why each other one waits, with no file, lock, clock or host read.

## Public API

| Module | What it gives |
|---|---|
| `model` | The on-disk records of format 1: `Ticket`, `Lease`, `Grant`, `Kept`, `Registration`, `Who`, `Ask`, `Growth`, `Slot`, `LockMode`, `TempLimits`, `Cap`, `Class`, `Priority`, `FORMAT`, `KNOWN_NEEDS` and the need names (`ALONE`, `CHECKOUT_CAP`, `SHARE_PERCENT`, `CHILD_ALLOCATION`, `APPLICATION_GRANT`, `EXPLICIT_SHARE`), `connection_pool` and `POOL_PREFIX`. The limits and budget: `Limits` (`budget`), `Budget` (`kept`, `strictest`, `clamps`, `memory_ceiling`), `WaitingPolicy`. `Pace`: how long a measured run took and how many threads it kept busy. Sizing with no config: `Ask::resources`, `Ask::fund_leaves`, `Ask::connections`, `Cap::from_amounts`. The data a plan reads: `Machine`, `CgroupMemory` and `DiskPolicy` |
| `schedule` | `plan` and `plan_with_child_rooms`, which take a `Now` with both clocks; `Plan`, `Verdict`, `Reason`, `Live`, `Waiter`, `Bound`; `most`, `never_fits`, `starved`, `machine_charge`, `holding_parent`, `pending_share_conflict`, `build_memory_room` and `PRESSURE_STOP`; and `share`: how suites that wait together divide the free threads (`flexible`, `LONG_MS`). A plan also keeps a long suite from starting below its floor, 2 threads or a quarter of the most it could hold, for its settle time |
| `request` | `Request`, `Wait` (`deadline`, `poll`, `POLL`) and `check_ask`, the checks an ask passes before it reaches the queue |
| `claim` | `uncovered` and `ClaimError`: the slots and locks a nested claim asks for that its enclosing run does not hold |
| `reason` | `reason_text`: why a run waits, in the one line every command and view shows |

`Ask`, `Budget`, `Cap`, `Class`, `Limits`, `Machine`, `Priority`, `Slot`, `connection_pool`, `POOL_PREFIX`, `Request` and `Wait` are also at the crate root. The `test-defaults` feature adds `Limits::test_defaults`, the limits an empty `[reserve]` gives, for the tests of crates that build a queue without a config.

## Depends on

- `fastgate-base`, for the run ID, `Amount` (reserves, caps and disk floors) and the byte formatter the wait reasons print with.
- `fastgate-diag`, because a reserve that leaves nothing, a bad ask and a bad connection pool are `Diagnostic`s with queue codes.
- `serde`, because tickets, leases and the plan serialize into the queue's files and the `--json` documents.

## Tests

Unit tests sit beside the code (`cargo test -p fastgate-schedule`): the planner's in `src/schedule/tests/`, the sizing rules' in `src/model/sizing/tests.rs`, and the limits' in `src/model/limits.rs`. Each builds its machine, tickets and leases as values, so none reads the host.
