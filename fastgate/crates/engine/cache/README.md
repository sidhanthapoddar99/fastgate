# fastgate-cache

The results cache: it fingerprints the inputs of a check, which are the whole checkout or what the check declares, makes a key of them, and reuses a pass only under the same key.

## Public API

| Module | What it gives |
|---|---|
| `input` | `InputStamp` and `InputKind`: one declared path, its kind and its SHA-256 digest. `declared_input` and `recheck_input` take a stamp. `verify_inputs_at` checks saved stamps |
| `files` | `Files`: the list that Git gives of a checkout's files, with a digest of each one, kept in an index so an unchanged file is not read again. `look` takes it, `again` names what moved since, and `ignored` reads the folders and files that Git ignores, with the installed packages by their manager's own record. |
| `declared` | `Place`, `Listing`, `Request`, `RunInputs`, `Whole`, `collect_shared_verdict`, `covered_units` and `search`: the checkout's files and the tools that a target's key counts, looked at before and after the command, so an input edited during the run refuses reuse. `ignored_hints` names the ignored files that a target's globs match |
| `ordinary` | `Results`, the store of one project's passes and what lies beside them: `open_verdict`, `passes`, `take_back`, `end_all`, `verdict_key`, `verdict_cases`, `keep_names` and `case_names` for the `CaseNames` of a pass, the hints for files beside the index, the marks under which mise named the program its folders give (`Agreed`), and the verdict notes. `VerdictKey`, `VerdictPass`, `VerdictScope`, `VerdictNote`, `VerdictState` and `PassCounts`. `compared::Compared` is what the run graph would have done with a target beside what the passes did |
| `ordinary::Passes` | The one place that reads and writes a pass, for one run in one checkout: `look_up` and `accept` for a stored one, `may_store` and `store` for a new one, `since_failure`, `start` and `fail` for the marks that end older ones, `block` for the `Block` of an attempt, which ends them when the run is killed or cannot write its mark. The blocks and the marks lie in folders of their own, `blocks/` and `marks/`, which the clean-up of the passes never enters. The file `era` beside the passes is for a failure that finds no room for its mark: it is deleted then, and an attempt that began before stores no pass. `Outlives` says that an older pass can come back. `accept` and `store` ask for the marks in one step with the lock of the store, which each mark has alone. `Lookup` and `BoundLookup` (`Miss`, `Hit`, `Sample`, `Disabled`) are a reuse decision bound to its `Attempt`. `SampleRate` draws the one hit that a run checks, `NotStored` says why a pass is not kept, and `Distrust` what a wrong pass costs its target |
| `graph` | What a run writes into the run graph beside its passes: `Beside`, the thread between a run and its graph, with `look`, `replies`, `start`, `red`, `withdraw`, `finish`, `word` for a green that waited, and `here` for the works that a worktree used last; `withdraw_everywhere` and `stopped_everywhere`, for a process that outlives the run; `Found`, the graph that a run found for itself, with `Masks`, which hides the secrets in a name; `RunNumbers`, which stand for a run in the graph; `Question`, `Builds`, `Files` and `Reply`, for what the graph would answer a target with; `Work` and `Scope`, made from a `VerdictKey`; `Row`, one judged work with all that it rests on; `Facts` and `RunFact`, for what no file holds, and `Over`, the files of a checkout. `VerdictKey::marks_in` gives the number that ends a row together with the passes of its target. The numbers that stand in a stored graph for roles and kinds are in `graph/numbers.rs`, and none of them ever changes its meaning |
| `maintenance` | `status` and `prune`: inspect and retire only the cache files whose owner fastgate can verify. `Policy`, `Status`, `Pruned` and `Disable` |
| `Unkeyable` | why a pass could not be keyed or reused, at the crate root. Its message never holds an input's value |

A verdict key holds the target triple the crate was built for, which `build.rs` passes in as `FASTGATE_CACHE_TARGET`. `maintenance` has a Linux version and a portable one with the same names.

## Depends on

- `fastgate-base`, for the regular-file reads, atomic writes, file locks, hex, the credential-path check and the `PATH` lookup of a check's tools.
- `fastgate-graph`, for the file format of a run graph.
- `fastgate-workspace`, for the selection model that maps a unit to its paths, the Git file list and ignore rules, and the `[cache]` config section.
- `fastgate-store`, for the cache home, the project ID and the folders each project's passes and runs live in.
- `sha2` for the input and key digests, and `sha1` for the Git blob ID of a file's bytes.
- `serde` and `serde_json`, because a pass record and a disable reason are JSON files.
- `getrandom`, for the draw of the hit that a run checks.
- `tempfile`, only in tests, for fixture folders.
- `rustix` (Unix), for the no-follow folder walk and the `fstat` and `fsync` calls of maintenance.

## Tests

Unit tests sit beside the code. The larger suites are in `src/declared/tests/` and `src/ordinary/tests/` (the passes and their marks in `src/ordinary/passes/tests/`), and `input/fingerprint.rs`, `probe.rs`, `ordinary/passes/lookup.rs` and the `maintenance` files hold their own. Run them with `fastgate run engine` from the repo root, or from `fastgate`:

```sh
cargo test -p fastgate-cache   # under the repository's memory guard, which AGENTS.md names
```
