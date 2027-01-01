# fastgate-base

Small helpers that two or more fastgate crates need, with no domain types beyond the run ID: nothing here knows a config section, a queue or a cargo project.

## Public API

| Module | What it gives |
|---|---|
| `fs` | `io_fault`: the `FG5005` diagnostic for a filesystem step that failed |
| `fs::regular` | `open`, `read`, `read_from`, `absent_or_regular`, `open_plain_dir` and `Refused`: open only a regular file, never through a link and never blocking on a pipe, and read at most a bounded number of bytes |
| `fs::atomic` | `write`, `write_with`, `create_new`, `create_dir`, `write_before` (Linux), `land` and its `Landed` (a file in place whose flush comes later), `Written`, `TEMP_PREFIX`, `temp_prefix`, `made_by_another`: replace a file atomically and flush its folder; a failure is `FG5005` |
| `fs::era` | `begin`, `now` and `end`: the era of a folder of results. A result is kept only when the era in which its making began still lasts, and a full disk lets anyone end it, because that only deletes a file |
| `fs::alive` | `Sign::of_life` makes a file that says that its owner lives, and `owner` asks it: `Lives`, `Gone` or `None`. The system takes the lock back when the process ends, however it ends |
| `fs::mapped` | `refused`: why no file in a folder may be written through a map now, because a full btrfs ends the process at such a write |
| `fs::flock` | `FileLock`: an advisory lock released when its owner is done, even while another descriptor is open |
| `fs::file` | `FileId`, `id_from_file`, `id_at`, `id_following`, `id_with_metadata`, `is_link`, `modified`, `changed`, `attributes`, `id_from_metadata` (Unix), `open_windows` (Windows): the identity of an opened file or folder, with no bytes read |
| `fs::inspect` | `metadata`, `absolute`, `split_absolute`, `regular`, `identity`, `Identity`, `directories`, `DirectoryIdentity`: inspect a path without following a link in any component (`absolute` follows on Unix an ancestor link only root can change, through `fs::reach`), and record a file's or folder's revision |
| `fs::reach` | `reach`, `Reached`: on Unix, reach an absolute path one folder at a time through open handles with `O_NOFOLLOW`, following a link only when every folder from `/` down to it belongs to root and no one else may write it, such as `/bin` or macOS `/var`; read, inspect or watch for the absence of the last part from the folder reached |
| `fs::tree` (Linux) | `clear`, `open_to_clear`, `unlink`, `descriptor_reference`, `DIRECTORY`, `WITHIN`: empty a private folder tree from an open folder, with no link followed and no mount crossed; it goes on after an entry it cannot remove and gives the first error |
| `fs::upkeep` | `share`, `locked`, `used_by`, `Rule`, `Look`, `Notes`, `clean`, `list`, `opened`, `KEPT`: the build folders in fastgate's home, and the one rule by which each goes: its checkout is gone, on a file system that is there now and seen by this machine or container, or nobody used it for 30 days in two looks on different days. A folder that a run holds stays |
| `sync` | `lock`: take a mutex, also after a thread panicked while it held it |
| `launch` | `spawn`, `output`, `status`, `wait_until` (a child's exit or a deadline, woken by the exit, not by polling), `replace` (Unix), `replace_current` (Linux): start a child; on Linux every spawn registers with `reaper`. `locked` runs a spawn under the process-wide spawn lock on macOS, where a pipe is made before it is marked close-on-exec and a parallel spawn could inherit it; Linux and Windows take no lock |
| `reaper` (Linux) | the process-wide register of direct children: `spawn`, `spawn_with`, `output`, `reap_unregistered`, `retired`, `WAIT_EXIT`, `OBSERVE_EXIT`. The background reaper that uses it lives in `fastgate-exec` |
| `proc` (Linux) | `Stat` (`parse`, `parse_bytes`, `field`, `number`, `state`, `parent`, `group`, `session`, `threads`, `start_time`), `command_name`, `stat_path`, `vanished`, `BOOT_ID`: `/proc/<pid>/stat` fields past a command name that may hold spaces and parentheses |
| `RunId` | one run's ID: a safe file name, `new` validates it (`FG8008`), `generate` makes a unique one; serialized as a string |
| `hex` | `encode`, `push`: lowercase hex, two digits per byte |
| `format` | `bytes`, `duration` and `threads`, the one formatter of bytes, of durations and of a number of threads that every view uses: a byte count in the largest binary unit that keeps it at or above 1, with one decimal (`512 B`, `384.0 MiB`, `1.5 GiB`); a duration as `850ms`, `4.2s`, `38s`, `1m02s` or `2h05m`; threads on average as `12` or `9.3` |
| `widths` | `Widths`, `Width`, `Kind` and `Saw`: how many threads and how much memory a run held, and since when. `thread_time` is the one sum of its threads times how long it had them, which its processor time is a share of. It is `None` when a change is missing |
| `glob` | `path`: the one path glob dialect. `/` is a literal separator, and `\` separates folders on Windows and escapes elsewhere; each caller words its own error |
| `secret` | `is_secret_name`: whether a variable, flag, label or header name marks its value as a secret (one of the secret words, or a `_KEY` ending, with case ignored and `-` read as `_`) |
| `questions` | `beside` runs a question to another program, such as Git, in a thread, and `ended` waits until none is left. A capture without a cgroup counts each child of this process as part of its tree, so it waits for them |
| `threads` | `own`, `own_or_one`: the threads this process may run on, by its CPU affinity and its cgroups' CPU limits. The system is asked once, so a limit that changes meanwhile counts from the next command on. `clippy.toml` refuses the standard library's own question |
| `toolchain_files` | `NAMES` and `places`: the files that name a folder's Rust toolchain, and every place above a folder where rustup looks for one, in its order |
| `time` | `now_ms`, `millis`: milliseconds since the Unix epoch, and a duration in whole milliseconds, saturating |
| `env` | the `FASTGATE_*` variable names and the lease's names: `LEASE_ENV`, `THREADS_ENV`, `TOOL_WIDTH_ENV_NAMES`, `LEASE_ENV_NAMES` and the rest, with `ALL` and `PREFIX`, and `ASK_ONLY`, which keeps rustup and mise from installing a toolchain |
| `forbidden` | `forbidden(path)`: whether a path names a credential file (`.env`, `.env.*` but `.env.template`, `.cswap`) |
| `executable` | `candidates`, `is_executable`: the `PATH` lookup order and the executable check |
| `amount` | `Amount`, `Unit`, `parse` and the `THREADS_PATTERN` and `MEMORY_PATTERN` schema patterns: thread counts, memory sizes and percentages written as text |
| `duration` | `parse` and `PATTERN`: durations such as `1m30s` |
| `process` | `Identity` (`this`, `of`, `parent`, `alive`), `Birth`, `Alive`, `same_boot` and `ExitWaiter`: a process named by its ID and its start, so a reused ID never passes for it. `parent` gives the parent recorded at its first call, and `None` once that parent has died, even after another process adopts this one. `ancestors`: the processes above this one with the names of their programs, never a command line. `is_uuid` and `boot_id`: the kernel boot ID and its shape check. `linux::signal_pinned` signals a process only after the caller's check says yes, asked while a pidfd holds the process |
| `own_program` | `startable`: a path that starts the file this process runs, here or in a program it is handed to, also after an install or a build put another file at its place (Linux: `/proc/<pid>/exe` while this process lives); `own`, `Own`, `stamp`, `Stamp`, `again`, `restart` and `RESTARTS` for the live view's restart after an update |
| `starter` | `Starter`: who started this command, an agent, a person at a terminal, a CI server, a script, or unknown when the evidence conflicts or cannot be read. `of_this_process` looks once: the nearest known agent among the processes above, then the variables that agents set, then `CI`, then the terminal. `take_over` takes the answer of the process that restarted this one. `starter/agents.rs` holds the one table of agents, and `is_mark` says which variables only mark an agent, so the workspace's session rule keeps them out of a pass's key |
| `bounded_io`, `io_pool`, `deadline` | bounded reads and writes of small local files on worker pools that a stalled kernel call cannot block (`read_before`, `write_before`, `within`, `READ_TIMEOUT`), the pools themselves (`WORKER_THREADS`, `WORKER_BACKLOG`) and `MonotonicDeadline` |

The `test-pool` feature adds `bounded_io::testing::queue_read`, which puts a job straight on the queue readers' channel so a test can fill its backlog, and `bounded_io::testing::inline`, which runs a test's bounded reads on its own thread so a short deadline never waits behind readers other tests keep busy. Only the queue's and exec's test builds turn it on.

## Depends on

- `fastgate-diag`, because an atomic write fails with a `Diagnostic` (`FG5005`) and a bad run ID is one too.
- `globset`, the glob engine behind `glob::path`.
- `serde`, because `Amount` and `RunId` keep their serialize and deserialize forms, and file identities serialize into receipts.
- `tempfile`, for the temporary file an atomic write renames into place.
- `libc` (Unix), for the no-follow and non-blocking open flags.
- `rustix` (Unix), for what tells one file system or machine from another in `fs::upkeep`, and on Linux for the pidfd and `waitid` calls and the folder calls of `fs::tree`.
- `winapi-util` (Windows), for a handle's volume serial number and file index.

## Used by

`fastgate-exec`, `fastgate-workspace`, `fastgate-store`, `fastgate-schedule`, `fastgate-queue`, `fastgate-cache`, `fastgate-lint`, `fastgate-run`, `fastgate-status` and `fastgate` (the CLI).

## Tests

Unit tests sit beside the code in each module (`cargo test -p fastgate-base`). The adopted-child reaper's tests, which also cover the register, are in `crates/engine/exec/tests/reaper.rs`.
