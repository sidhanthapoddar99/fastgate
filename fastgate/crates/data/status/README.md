# fastgate-status

Gathers the machine status document that `fastgate status --machine` prints and every view draws, so two views cannot disagree. Every reader only reads, and the queue is read without its admission lock, so a run never waits on a view.

## Public API

| Module or type | What it gives |
|---|---|
| `doc` (also at the crate root) | `Status`, the whole document, and `FORMAT`. `Part<T>` holds each part as read, none or unknown, each with why, so a value that could not be read never shows as 0. `Shared<T>` holds a part that can be large: every document has the same one until the next read, and `Shared::same` says so, so a view works on it once. The parts: `Machine`, `LocalTime`, `Share`, `Pressure`, `Point`, `Capability`, `Remote`; `QueueView`, `Running`, `Waiting`, `Budget`, `Damaged`; `History`, `Timings`, `CaseLists`; `Analytics`, `Builds`, `ConfigView`; `ProjectInsights`, `Insight` |
| `Gatherer`, `Setup`, `Disk` | reads every part on its own clock and assembles the document. `Setup::whole` also reads what only a one-shot document lists: the finished runs, the times of every target and the numbers of each project. The calls: `new`, `first` (only what needs no wait, with the rest marked as not read yet), `gather`, `refresh_all`, `want_cases`, `want_activity`, `want_runs` and `want_runs_window`. `want_runs` selects projects to omit and extra lists to read. `want_runs_window` selects the visible part of a run list. The build folders are skipped, measured before returning, or measured on a thread |
| `wait` | `of`, `QueueWait`, `Holder`, `WaitReader`: where one run stands in the queue, for its own progress view while it waits |
| `advice` | `configured`, `configured_at`: what a project's config says to its suggestions, for the document and for `fastgate improve` |
| `ignored` | `with_list`, `root_at`: the entries of a project as they stand with its own list of what is ignored |
| `builds` | `worktrees`, `build_folders`, `allocated`, `measure`: the disk a checkout's build folders hold |

## Depends on

- `fastgate-analytics`, for the store's history, target and case timings, and the suggestions of each project.
- `fastgate-projects`, to say which projects lie only in temporary folders.
- `fastgate-base`, for the clock the document and each part are stamped with.
- `fastgate-workspace`, to load the config in view, masked as `config show` masks it, and to open a folder's git checkout and its worktrees.
- `fastgate-diag`, for the store reader's result and the config-not-found code.
- `fastgate-store`, for the queue's and the store's paths in the home and the project ID.
- `fastgate-exec`, to say whether IO accounting and write sampling work on this machine.
- `fastgate-queue`, for the queue's snapshot, the machine readers, the CPU window and the disk probes.
- `fastgate-schedule`, for the limits, the run classes and the reason a run waits.
- `serde` and `serde_json`, because the document is JSON and a reader reads it back.

Its tests also turn on the `test-scratch` feature of `fastgate-exec` and use `tempfile`.

## Tests

Unit tests sit beside the code: the waiting place in `src/wait/tests.rs`, the rest in each module. `tests/fixtures/status.json` is a whole document that must read and write. Run them with `fastgate run status` from the repo root, or from `fastgate`:

```sh
cargo test -p fastgate-status   # under the repository's memory guard, which AGENTS.md names
```
