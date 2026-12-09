# fastgate-cache

The results cache: it fingerprints the inputs a check declares, records a passing result with those fingerprints, and reuses the pass only while every input still matches.

## Public API

| Module | What it gives |
|---|---|
| `input` | `InputStamp` and `InputKind`: one declared path, its kind and its SHA-256 digest. `declared_input`, `declared_live_link`, `declared_dangling_link`, `directory_input` and `recheck_input` take a stamp. `compare_inputs`, `inputs_match`, `verify_inputs_at`, `refresh_inputs` and `refresh_inputs_at` check saved stamps against the disk |
| `declared` | `Request`, `RunInputs`, `collect_verdict`, `covered_units` and `search`: the inventory a run's changed-path selector and tools reach, taken before and after the command, so an input edited during the run refuses reuse. `default_excludes` and `ignored_hints` name the paths left out |
| `ordinary` | `Results`, the pass records of one project: `open_verdict`, `lookup_verdict`, `remember_verdict`, `confirm_verdict`, `disable_verdict`, `verdict_key`, `verdict_cases`, the tree priors and the verdict notes. `Lookup` and `BoundLookup` (`Miss`, `Hit`, `Sample`, `Disabled`) are a reuse decision bound to its `Attempt`. `VerdictKey`, `VerdictPass`, `VerdictScope`, `VerdictNote`, `VerdictState`, `PassCounts`, `Coverage` and `SampleRate`, which re-runs a sample of hits |
| `maintenance` | `status`, `results_bytes`, `enable`, `enable_with`, `prune`, `prune_automatically`, `record_disable`, `reset_generation` and `RunActivity`: inspect, disable and retire only the cache files and run folders whose owner fastgate can verify. `Policy`, `Status`, `Pruned`, `Disable`, `Enable`, `QueueIdle` and `PRUNING_RUN_PREFIX` |
| `Unkeyable` | why a pass could not be keyed or reused, at the crate root. Its message never holds an input's value |

A verdict key holds the target triple the crate was built for, which `build.rs` passes in as `FASTGATE_CACHE_TARGET`. `maintenance` has a Linux version and a portable one with the same names.

## Depends on

- `fastgate-base`, for the regular-file reads, atomic writes, file locks, hex, the credential-path check and the `PATH` lookup of a check's tools.
- `fastgate-workspace`, for the selection model that maps a unit to its paths, the Git file list and ignore rules, and the `[cache]` config section.
- `fastgate-store`, for the cache home, the project ID and the folders each project's passes and runs live in.
- `fastgate-diag` is listed in `Cargo.toml`, but no code in the crate uses it now.
- `sha2` for the input and key digests, and `sha1` for the Git blob ID of a file's bytes.
- `serde` and `serde_json`, because a pass record and a disable reason are JSON files.
- `getrandom`, for the sample that re-runs a hit.
- `tempfile`, for a disable record written into place.
- `rustix` (Unix), for the no-follow folder walk and the `fstat` and `fsync` calls of maintenance.

## Tests

Unit tests sit beside the code. The larger suites are in `src/declared/tests/` and `src/ordinary/tests/`, and `input/fingerprint.rs`, `inventory.rs`, `probe.rs`, `ordinary/lookup.rs` and the `maintenance` files hold their own. Run them with `./ctl test fastgate`, or from `apps/fastgate`:

```sh
../../scripts/common/memory-scope.sh -- cargo test -p fastgate-cache
```
