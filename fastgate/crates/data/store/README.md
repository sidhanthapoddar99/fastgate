# fastgate-store

Owns fastgate's home folder (`$FASTGATE_HOME`, else `$HOME/.fastgate`): where it is, its layout and `VERSION`, the project IDs, the case keys, the folders of the run graphs, the run logs and the checkout lock.

## Public API

| Module or type | What it gives |
|---|---|
| `locate`, `locate_from`, `Located`, `Source`, `DEFAULT_DIR`, `DEFAULT_TEXT` | where the home is and what chose it, with nothing on disk read or created. This is the one copy of that rule |
| `Home`, `entry_dir`, `PROJECT_ID_FILE` | an open home: located, in a format this build knows, with its folders made. `open` and `existing` open it; `path`, `project_dir` and `cache_dir` give every path a writer uses, so each path is spelt once |
| `Area`, `Kind`, `CacheShare`, `VERSION_FILE` | the home's layout: each entry, what it holds and the one crate that writes it; and each owner's subfolder of a project's cache folder |
| `ProjectId`, `MAX_PROJECT_ID_LEN` | a project's folder name in the home: the config's `project.id`, else one derived from the git common folder, so every worktree of a repository shares it |
| `CaseKeys` | the random key kept in the home, and the keyed digests that history stores in place of a case's name and a run graph in place of a key |
| `version` | `Version`, `read`, `parse`, `check`, `STATE_FORMAT`, `OLDEST_USABLE`: the `VERSION` file, read with care because the home is shared |
| `first_use` | `scan`, `Scan`, `allowed`, `unknown_state`: whether a home with no `VERSION` is new, or holds state in an unknown format |
| `run_graphs` | `Place`, `Kept`, `all`, `aside`, `ASIDE`: the folder of a project's run graph, named by the Git common folder and the project's path in it, and the note in it that says whose it is and when a run used it last |
| `logs` | `MAX_AGE`, the 30 days that logs stay, `destination`, `Activity`, `new_file`, `TextLog`, `wrote`, `wrote_folder`: the managed log area, its retention lock, the stamp beside it that lets a writer skip the prune for an hour while under 16 MiB was written, and a text log bounded in size that still drains its producer |
| `logs::started` | `Started`, `newest`, `any_runs`, `reported`: what a run or a gate leaves at its start, which says of a killed run that it began, and of a project that a run is alive |
| `checkout_lock` | `exclusive`, `share`, `Hold`, `Unlockable`: the lock in a Git folder that a gate holds alone and standalone runs share. On Linux a run inside the lock's holder does not wait for it |
| `fault` | `wrong_kind`: the diagnostic for a home entry of the wrong kind |

## Depends on

- `fastgate-base`, for the safe file reads, atomic writes, file identities and file lock, the `FASTGATE_HOME` variable name, and the hex encoder of project IDs.
- `fastgate-diag`, because a home that cannot be opened, read or written is a `Diagnostic`.
- `serde`, because the layout, the located home and project IDs serialize into `--json` documents, and `serde_json`, for what a run leaves at its start.
- `sha2`, for the digest in a derived project ID and the keyed case digests.
- `getrandom`, for the operating system's random source that seeds the case key on every platform.
- `tempfile`, for the private file a staged log is written to first.
- `libc` and `rustix` (Unix), for the no-follow, non-blocking opens and the parent process ID.
- `dirs-sys` (Windows), for the user's profile folder.

## Tests

Unit tests sit beside the code in each module. Run them with `fastgate run data` from the repo root, or from `fastgate`:

```sh
cargo test -p fastgate-store   # under the repository's memory guard, which AGENTS.md names
```
