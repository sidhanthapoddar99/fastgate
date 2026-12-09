# fastgate-base

Small helpers that two or more fastgate crates need, with no domain types: nothing here knows a config section, a queue, a run or a cargo project.

## Public API

| Module | What it gives |
|---|---|
| `fs::regular` | `open`, `read`, `read_from`, `absent_or_regular`, `open_plain_dir` and `Refused`: open only a regular file, never through a link and never blocking on a pipe, and read at most a bounded number of bytes |
| `fs::atomic` | `write`, `write_with`, `create_new`, `create_dir`, `write_before` (Linux), `Written`, `TEMP_PREFIX`, `temp_prefix`, `made_by_another`: replace a file atomically and flush its folder; a failure is `FG5005` |
| `fs::flock` | `FileLock`: an advisory lock released when its owner is done, even while another descriptor is open |
| `launch` | `spawn`, `output`, `status`, `replace` (Unix), `replace_current` (Linux): start a child; on Linux every spawn registers with `reaper` |
| `reaper` (Linux) | the process-wide register of direct children: `spawn`, `spawn_with`, `output`, `reap_unregistered`, `retired`, `WAIT_EXIT`, `OBSERVE_EXIT`. The background reaper that uses it lives in `fastgate-exec` |
| `forbidden` | `forbidden(path)`: whether a path names a credential file (`.env`, `.env.*` but `.env.template`, `.cswap`) |
| `executable` | `candidates`, `is_executable`: the `PATH` lookup order and the executable check |
| `amount` | `Amount`, `Unit`, `parse` and the `THREADS_PATTERN`, `MEMORY_PATTERN` and `PERCENT_PATTERN` schema patterns: thread counts, memory sizes and percentages written as text |
| `duration` | `parse` and `PATTERN`: durations such as `1m30s` |

## Depends on

- `fastgate-diag`, because an atomic write fails with a `Diagnostic` (`FG5005`) and the regular-file checks use its file identity helpers.
- `serde`, because `Amount` keeps the serialize and deserialize forms it had in the config crate.
- `tempfile`, for the temporary file an atomic write renames into place.
- `libc` (Unix), for the no-follow and non-blocking open flags.
- `rustix` (Linux), for the pidfd and `waitid` calls of the child register.

## Used by

`fastgate-exec`, `fastgate-workspace`, `fastgate-store`, `fastgate-queue`, `fastgate-cache`, `fastgate-lint`, `fastgate-run`, `fastgate-status`, `fastgate-db` and `fastgate` (the CLI).

## Tests

Unit tests sit beside the code in each module (`cargo test -p fastgate-base`). The adopted-child reaper's tests, which also cover the register, are in `crates/engine/exec/tests/reaper.rs`.
