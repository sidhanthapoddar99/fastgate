# fastgate-cache

The results cache: it fingerprints the inputs of a check, which are the whole checkout or what the check declares, makes a key of them, and reuses a pass only under the same key.

## Public API

| Module | What it gives |
|---|---|
| `input` | `InputStamp` and `InputKind`: one declared path, its kind and its SHA-256 digest. `declared_input` and `recheck_input` take a stamp. `verify_inputs_at` checks saved stamps |
| `files` | `Files`: the list that Git gives of a checkout's files, with a digest of each one, kept in an index so an unchanged file is not read again. `look` takes it, `again` names what moved since, and `ignored` reads the folders and files that Git ignores, with the installed packages by their manager's own record. |
| `declared` | `Place`, `Listing`, `Request`, `RunInputs`, `Whole`, `collect_shared_verdict`, `covered_units` and `search`: the checkout's files and the tools that a target's key counts, looked at before and after the command, so an input edited during the run refuses reuse. |
| `ordinary` | `Results` keeps input keys, file indexes, hints, verdict notes and the sampling policy. `VerdictKey` identifies work and `CaseNames` names cases in a graph result. |
| `graph` | `Beside` owns the thread that reads and writes a project's graph. `answer` verifies a result and `accept` checks the selected proofs together. `start`, `red`, `withdraw` and `finish` record attempts and outcomes. `word` publishes a green after service retirement. `here` records the work a checkout used. |
| `maintenance` | Inspect retained files and preview or apply manual pruning. |
| `Unkeyable` | why a pass could not be keyed or reused, at the crate root. Its message never holds an input's value |

A verdict key holds the target triple the crate was built for, which `build.rs` passes in as `FASTGATE_CACHE_TARGET`. `maintenance` has a Linux version and a portable one with the same names.

## Depends on

- `fastgate-base`, for the regular-file reads, atomic writes, file locks, hex, the credential-path check and the `PATH` lookup of a check's tools.
- `fastgate-graph`, for the file format of a run graph.
- `fastgate-workspace`, for the selection model that maps a unit to its paths, the Git file list and ignore rules, and the config's keys for reuse.
- `fastgate-store`, for the cache home, the project ID and the folders each project's passes and runs live in.
- `sha2` for the input and key digests, and `sha1` for the Git blob ID of a file's bytes.
- `serde` and `serde_json`, because the result details and disable reasons use JSON.
- `getrandom`, for the draw of the hit that a run checks.
- `tempfile`, only in tests, for fixture folders.
- `rustix` (Unix), for the no-follow folder walk and the `fstat` and `fsync` calls of maintenance.

## Tests

Unit tests live beside the code, including the graph, file verification and declared input suites.

```sh
cargo test -p fastgate-cache   # under the repository's memory guard, which AGENTS.md names
```
