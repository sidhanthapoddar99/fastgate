# fastgate-cache

The results cache: it fingerprints the inputs of a check, which are the whole checkout or what the check declares, makes a key of them, and reuses a pass only under the same key.

## Public API

| Module | What it gives |
|---|---|
| `input` | `InputStamp` and `InputKind`: one declared path, its kind and its SHA-256 digest. `declared_input` and `recheck_input` take a stamp. `verify_inputs_at` checks saved stamps |
| `files` | `Files`: the list that Git gives of a checkout's files, with a digest of each one, kept in an index so an unchanged file is not read again. `look` takes it, `again` names what moved since, and `ignored` reads the folders and files that Git ignores, with the installed packages by their manager's own record. `Thing` is what a record of opened files asks about: a path, the names in a folder, the paths below one, or the files that an import name finds. `state` says what stands at a path or in a folder on the disk now, as a `State` that two looks can compare |
| `declared` | `Place`, `Listing`, `Request`, `RunInputs`, `Whole`, `collect_shared_verdict`, `covered_units` and `search`: the inventory a run's changed-path selector and tools reach, taken before and after the command, so an input edited during the run refuses reuse. `default_excludes` and `ignored_hints` name the paths left out |
| `ordinary` | `Results`, the pass records of one project: `open_verdict`, `lookup_verdict`, `remember_verdict`, `confirm_verdict`, `distrust_verdict`, `verdict_key`, `verdict_cases`, the hints for files beside the index and the verdict notes. `opened` gives `Records`, the one record of what each test of a target opened, for every runner: a Rust case or a Vitest or Jest test file. Tests come in a `Group`, such as one test program, and `ask`, `holding` and `keep` read and write the record (`Known`, `Passed`, `Gathered`, `Ended`, `Saw`). A `Place` puts it in the store for every checkout or beside one checkout, and a `Look` gives the state of each `files::Thing` as that place counts it. The caller says which file names configure its tools (`Configures`), so nothing here names a tool. `Lookup` and `BoundLookup` (`Miss`, `Hit`, `Sample`, `Disabled`) are a reuse decision bound to its `Attempt`. `VerdictKey`, `VerdictPass`, `VerdictScope`, `VerdictNote`, `VerdictState`, `PassCounts` `SampleRate`, which draws the one hit that a run checks, and `Distrust`, what a wrong pass costs its target |
| `maintenance` | `status` and `prune`: inspect and retire only the cache files whose owner fastgate can verify. `Policy`, `Status`, `Pruned` and `Disable` |
| `Unkeyable` | why a pass could not be keyed or reused, at the crate root. Its message never holds an input's value |

A verdict key holds the target triple the crate was built for, which `build.rs` passes in as `FASTGATE_CACHE_TARGET`. `maintenance` has a Linux version and a portable one with the same names.

## Depends on

- `fastgate-base`, for the regular-file reads, atomic writes, file locks, hex, the credential-path check and the `PATH` lookup of a check's tools.
- `fastgate-workspace`, for the selection model that maps a unit to its paths, the Git file list and ignore rules, and the `[cache]` config section.
- `fastgate-store`, for the cache home, the project ID and the folders each project's passes and runs live in.
- `sha2` for the input and key digests, and `sha1` for the Git blob ID of a file's bytes.
- `serde` and `serde_json`, because a pass record and a disable reason are JSON files.
- `getrandom`, for the draw of the hit that a run checks.
- `tempfile`, only in tests, for fixture folders.
- `rustix` (Unix), for the no-follow folder walk and the `fstat` and `fsync` calls of maintenance.

## Tests

Unit tests sit beside the code. The larger suites are in `src/declared/tests/` and `src/ordinary/tests/` (the disable marker in `src/ordinary/tests/disabled.rs`), and `input/fingerprint.rs`, `inventory.rs`, `probe.rs`, `ordinary/lookup.rs` and the `maintenance` files hold their own. Run them with `./ctl test fastgate`, or from `fastgate`:

```sh
../scripts/common/memory-scope.sh -- cargo test -p fastgate-cache
```
