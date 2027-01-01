# fastgate-analytics

Keeps fastgate's recorded history: the SQLite store in the home, the run, target and case timings it holds, what `fastgate home` reports about it, and the per-project insights drawn from those timings.

## Public API

| Module | What it gives |
|---|---|
| `store` | `Store` (open, migrate, write in one `batch`), `Reader` (read-only), `Schema`, `MIGRATIONS`, `Migration`, `check_usable`, `read_schema`, `OLDEST_KEY`, `BUSY_TIMEOUT`, `STORE_GENERATION`, `Import`, `COMMAND_TABLES`: `store-v<generation>.sqlite` in WAL mode, refused when a newer build made it unusable to this one. `Store`, `Reader`, `Schema` and `STORE_GENERATION` are also at the crate root. `Import` reads an export's rows into a store in memory, which every reader then reads like this machine's |
| `timings` | `record`, `open_reader`, `open_reader_at`, `target_stats`, `case_stats`, `all_target_stats`, `all_case_stats`, `case_history`, `recent_runs`, `recent_worktrees`, `last_case_count`, `worktree_results`, the row types (`RunRow`, `TargetRow`, `CaseRow`, `Completion`) and `Stats`, `CaseStats`, `KEEP_RUNS`: write a run's times in one batch and read them back |
| `timings::insights` | `read`, `History`, `Run`, `Target`, `Case`: the recorded timings that a look for suggestions reads, within a deadline |
| `home_status` | `status` and `Status`, `Entry`, `State`, `StoreInfo`, `StoreState`, `VersionState`: the home as it is on disk, read without creating or changing anything, including the store's schema |
| `insights` | `note`, `refresh`, `read`, `View`, `Current`, `Snapshot`, `Insight`, `UnitKind`, `Configured`, `Observation`, `GateSample`, `NativeUnit`, `MemorySample`, `Receipt`, `TempPeaks`: advisory per-project suggestions. The end of a run or gate only leaves its numbers with `note`. `refresh` works the suggestions out when somebody asks and keeps them, and a `View` does it for every project without writing. A caller copies a launcher's measured numbers into a `Receipt`, so this crate needs no queue types. `found` stores the findings that somebody else worked out |
| `insights::track` | `Tracked`, `Status`, `Told`, `Held`, `Warned`, `read`, `after_run`, `key_of`: each warning and suggestion of a project by a key that stays the same, and where it stands. A run stores what it warned of in the same batch as its times, and reads the rows of its project once to repeat the open ones |

## Depends on

- `fastgate-store`, for the home: its root, the store's and the cache's paths, project IDs, `VERSION` and the first-use scan that home status reports.
- `fastgate-base`, for bounded no-follow reads, atomic writes, file locks and identities, the clock and the run ID.
- `fastgate-diag`, because every store failure is a `Diagnostic` with a home code.
- `rusqlite`, for the store. The `bundled-sqlite` feature, on by default, builds SQLite in; the CLI turns it on, and the cross-target checks run without it because bundling needs a C cross compiler.
- `serde` and `serde_json`, for the status types and the cached insight snapshots.

## Tests

Unit tests sit beside the code in each module (`cargo test -p fastgate-analytics`). `tests/concurrent/` runs many processes against one home: writers, killed writers, a reader and two upgraders; it is Unix only.
