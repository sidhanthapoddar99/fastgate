# fastgate-analytics

Keeps fastgate's recorded history: the SQLite store in the home, the run, target and case timings it holds, what `fastgate home` reports about it, and the per-project insights drawn from those timings.

## Public API

| Module | What it gives |
|---|---|
| `store` | `Store` (open, migrate, write in one `batch`), `Reader` (read-only), `Schema`, `MIGRATIONS`, `Migration`, `check_usable`, `read_schema`, `OLDEST_KEY`, `BUSY_TIMEOUT`, `STORE_GENERATION`, `Import`, `COMMAND_TABLES`: `store-v<generation>.sqlite` in WAL mode, refused when a newer build made it unusable to this one. `Store`, `Reader`, `Schema` and `STORE_GENERATION` are also at the crate root. `Import` reads an export's rows into a store in memory, which every reader then reads like this machine's |
| `timings` | `record`, `record_native`, `open_reader`, `open_reader_at`, `target_stats`, `case_stats`, `all_target_stats`, `all_case_stats`, `case_history`, `recent_runs_known`, `last_case_count`, `native_p95`, `worktree_results`, the row types (`RunRow`, `TargetRow`, `CaseRow`, `Completion`) and `Stats`, `CaseStats`, `KnownFailures`, `KEEP_RUNS`: write a run's times in one batch and read them back |
| `timings::insights` | `read`, `History`, `Run`, `Target`, `Case`, `CurrentRun`: the checkpointed timings the insights read without creating SQLite side files |
| `home_status` | `status` and `Status`, `Entry`, `State`, `StoreInfo`, `StoreState`, `VersionState`: the home as it is on disk, read without creating or changing anything, including the store's schema |
| `insights` | `refresh`, `preview`, `read`, `read_projects`, `Snapshot`, `Insight`, `UnitKind`, `Observation`, `GateSample`, `NativeUnit`, `MemorySample`, `Receipt`, `TempPeaks`: advisory per-project suggestions, cached per project. A caller copies a launcher's measured numbers into a `Receipt`, so this crate needs no queue types |

## Depends on

- `fastgate-store`, for the home: its root, the store's and the cache's paths, project IDs, `VERSION` and the first-use scan that home status reports.
- `fastgate-base`, for bounded no-follow reads, atomic writes, file locks and identities, the clock and the run ID.
- `fastgate-diag`, because every store failure is a `Diagnostic` with a home code.
- `rusqlite`, for the store. The `bundled-sqlite` feature, on by default, builds SQLite in; the CLI turns it on, and the cross-target checks run without it because bundling needs a C cross compiler.
- `serde` and `serde_json`, for the status types and the cached insight snapshots.

## Tests

Unit tests sit beside the code in each module (`cargo test -p fastgate-analytics`). `tests/concurrent/` runs many processes against one home: writers, killed writers, a reader and two upgraders; it is Unix only.
