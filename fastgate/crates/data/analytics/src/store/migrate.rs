//! The store's schema: forward-only steps, each applied once, in order, in one write transaction.
//!
//! The store carries two numbers: `user_version`, the schema written, and the `meta` row
//! [`OLDEST_KEY`], the minimum schema a build must know to use the store. An additive step only
//! raises the written schema. A step can also raise the minimum when older builds would misread
//! existing data after the migration. A build whose last known step is below that minimum refuses
//! to open the store or start a write.

mod builds;
mod full_runs;
mod graph;
mod holders;
mod ignored;
mod records;
mod short_ids;
mod summaries;
mod test_times;
mod written;

use super::open_error;
use fastgate_diag::{Diagnostic, Location, codes::home as code};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;

/// The `meta` key that holds the oldest schema that can use the store.
pub const OLDEST_KEY: &str = "oldest_usable_schema";

/// One schema step.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    /// The schema version after this step: 1 for the first, then one more each.
    pub version: u32,
    pub sql: &'static str,
    /// The oldest schema that can use the store after this step. It may rise up to this step's
    /// version.
    pub oldest_usable: u32,
}

pub(crate) const TIMINGS_SCHEMA: u32 = 2;
pub(crate) const CASE_KEYS_SCHEMA: u32 = 3;
pub(crate) const COMPLETION_SCHEMA: u32 = 4;
pub(crate) const NATIVE_TIMINGS_SCHEMA: u32 = 7;
pub(crate) const COMMANDS_SCHEMA: u32 = 9;
pub(crate) const ASKED_SCHEMA: u32 = 10;
pub(crate) const SAVED_SCHEMA: u32 = 11;
pub(crate) const STARTER_SCHEMA: u32 = 12;
pub(crate) const CASE_SETS_SCHEMA: u32 = 13;
pub(crate) const MEANS_SCHEMA: u32 = 14;
pub(crate) const OVERLAP_SCHEMA: u32 = 15;
pub(crate) const SUMMARIES_SCHEMA: u32 = 16;
pub(crate) const TRACKED_SCHEMA: u32 = 17;
pub(crate) const FULL_RUNS_SCHEMA: u32 = 18;
pub(crate) const SHORT_ID_SCHEMA: u32 = 19;
pub(crate) const HOLDERS_SCHEMA: u32 = 20;
pub(crate) const WAITS_SCHEMA: u32 = 21;
pub(crate) const WHY_RAN_SCHEMA: u32 = 22;
pub(crate) const UNITS_SCHEMA: u32 = 23;
pub(crate) const RECORDS_SCHEMA: u32 = 24;
pub(crate) const WIDTHS_SCHEMA: u32 = 25;
pub(crate) const GRAPH_SCHEMA: u32 = 26;
pub(crate) const BUILDS_SCHEMA: u32 = 27;
pub(crate) const TEST_TIMES_SCHEMA: u32 = 28;
pub(crate) const RERUN_CAUSE_SCHEMA: u32 = 29;
pub(crate) const REBUILT_SCHEMA: u32 = 30;
pub(crate) const WRITTEN_SCHEMA: u32 = 31;
pub(crate) const IGNORED_SCHEMA: u32 = 32;
pub(crate) const RECIPE_CACHE_SCHEMA: u32 = 33;

/// Every step, oldest first. Step 1 creates `meta`, where the oldest usable schema lives.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: "CREATE TABLE meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL) STRICT;",
        oldest_usable: 1,
    },
    Migration {
        version: TIMINGS_SCHEMA,
        sql: TIMINGS,
        oldest_usable: 1,
    },
    Migration {
        version: CASE_KEYS_SCHEMA,
        sql: CASE_KEYS,
        oldest_usable: 1,
    },
    Migration {
        version: COMPLETION_SCHEMA,
        sql: "ALTER TABLE target_run ADD COLUMN completion TEXT NOT NULL DEFAULT 'complete'
              CHECK (completion IN ('complete', 'stopped'));",
        oldest_usable: 4,
    },
    Migration {
        version: 5,
        sql: CACHE_HITS,
        oldest_usable: 4,
    },
    Migration {
        version: 6,
        sql: ENGINE_DIGESTS,
        oldest_usable: 4,
    },
    Migration {
        version: NATIVE_TIMINGS_SCHEMA,
        sql: NATIVE_TIMINGS,
        oldest_usable: 4,
    },
    Migration {
        version: 8,
        sql: COMMANDS,
        oldest_usable: 4,
    },
    Migration {
        version: COMMANDS_SCHEMA,
        sql: KEPT_DAYS,
        oldest_usable: 4,
    },
    Migration {
        version: ASKED_SCHEMA,
        sql: ASKED,
        oldest_usable: 4,
    },
    Migration {
        version: SAVED_SCHEMA,
        sql: SAVED,
        oldest_usable: 4,
    },
    Migration {
        version: STARTER_SCHEMA,
        sql: STARTER,
        oldest_usable: 4,
    },
    Migration {
        version: CASE_SETS_SCHEMA,
        sql: CASE_SETS,
        oldest_usable: 4,
    },
    Migration {
        version: MEANS_SCHEMA,
        sql: MEANS,
        oldest_usable: 4,
    },
    Migration {
        version: OVERLAP_SCHEMA,
        sql: "ALTER TABLE command_target ADD COLUMN overlap INTEGER;",
        oldest_usable: 4,
    },
    Migration {
        version: SUMMARIES_SCHEMA,
        sql: summaries::SUMMARIES,
        oldest_usable: 4,
    },
    Migration {
        version: TRACKED_SCHEMA,
        sql: TRACKED,
        oldest_usable: 4,
    },
    Migration {
        version: FULL_RUNS_SCHEMA,
        sql: full_runs::FULL_RUNS,
        oldest_usable: 4,
    },
    Migration {
        version: SHORT_ID_SCHEMA,
        sql: short_ids::SHORT_IDS,
        oldest_usable: 4,
    },
    Migration {
        version: HOLDERS_SCHEMA,
        sql: holders::HOLDERS,
        oldest_usable: 4,
    },
    Migration {
        version: WAITS_SCHEMA,
        sql: WAITS,
        oldest_usable: 4,
    },
    Migration {
        version: WHY_RAN_SCHEMA,
        sql: WHY_RAN,
        oldest_usable: 4,
    },
    Migration {
        version: UNITS_SCHEMA,
        sql: UNITS,
        oldest_usable: 4,
    },
    Migration {
        version: RECORDS_SCHEMA,
        sql: records::RECORDS,
        oldest_usable: 4,
    },
    Migration {
        version: WIDTHS_SCHEMA,
        sql: "ALTER TABLE command_run ADD COLUMN widths TEXT;",
        oldest_usable: 4,
    },
    Migration {
        version: GRAPH_SCHEMA,
        sql: graph::GRAPH,
        oldest_usable: 4,
    },
    Migration {
        version: BUILDS_SCHEMA,
        sql: builds::BUILDS,
        oldest_usable: 4,
    },
    Migration {
        version: TEST_TIMES_SCHEMA,
        sql: test_times::TEST_TIMES,
        oldest_usable: 4,
    },
    Migration {
        version: RERUN_CAUSE_SCHEMA,
        sql: "ALTER TABLE command_target ADD COLUMN rerun_cause TEXT;",
        oldest_usable: 4,
    },
    Migration {
        version: REBUILT_SCHEMA,
        sql: "ALTER TABLE command_target ADD COLUMN rebuilt TEXT;",
        oldest_usable: 4,
    },
    Migration {
        version: WRITTEN_SCHEMA,
        sql: written::WRITTEN,
        oldest_usable: 4,
    },
    Migration {
        version: IGNORED_SCHEMA,
        sql: ignored::IGNORED,
        oldest_usable: 4,
    },
    Migration {
        version: RECIPE_CACHE_SCHEMA,
        sql: written::RECIPE_CACHE,
        oldest_usable: 4,
    },
];

/// Step 21 keeps what each target waited for others inside its wall time. NULL, as in every row an
/// older fastgate wrote: nobody recorded it. A step never changes once a home can have it, so this
/// one still makes `broker_wait_ns`, which nothing reads.
const WAITS: &str = "
ALTER TABLE command_target ADD COLUMN others_wait_ns INTEGER;
ALTER TABLE command_target ADD COLUMN broker_wait_ns INTEGER;
ALTER TABLE target_run ADD COLUMN others_wait_ns INTEGER;
ALTER TABLE target_run ADD COLUMN broker_wait_ns INTEGER;
";

/// Step 22 keeps why no earlier pass answered for a target that ran: one word, the parts of its key
/// that were different, one a line, and the first name the run had. NULL: nobody recorded it.
const WHY_RAN: &str = "
ALTER TABLE command_target ADD COLUMN why_ran TEXT;
ALTER TABLE command_target ADD COLUMN ran_changed TEXT;
ALTER TABLE command_target ADD COLUMN ran_name TEXT;
";

/// Step 23 keeps the units of a gate's lint, typecheck and check, and how many uncommitted files
/// a command had, zero for a clean checkout. The time of a unit that a pass answered is that of the
/// last run of it. NULL: nobody recorded it.
const UNITS: &str = "
CREATE TABLE command_unit (
  command_id TEXT NOT NULL REFERENCES command_run (id) ON DELETE CASCADE,
  step TEXT NOT NULL,
  unit TEXT NOT NULL,
  status TEXT NOT NULL,
  reused INTEGER NOT NULL,
  time_ns INTEGER,
  why_ran TEXT,
  ran_changed TEXT,
  ran_name TEXT,
  PRIMARY KEY (command_id, step, unit)
) STRICT, WITHOUT ROWID;
ALTER TABLE command_run ADD COLUMN uncommitted INTEGER;
";

/// Step 2 records the time of each run, target, and test case. Pruning a run removes its
/// target and case rows.
const TIMINGS: &str = "
CREATE TABLE run (
  id TEXT PRIMARY KEY NOT NULL,
  project TEXT NOT NULL,
  started_ms INTEGER NOT NULL,
  commit_id TEXT,
  worktree TEXT NOT NULL,
  width INTEGER NOT NULL,
  load_max REAL,
  over_full INTEGER NOT NULL,
  fast_gate TEXT NOT NULL,
  filter TEXT
) STRICT;
CREATE INDEX run_by_project ON run (project, started_ms);
CREATE TABLE target_run (
  run_id TEXT NOT NULL REFERENCES run (id) ON DELETE CASCADE,
  target TEXT NOT NULL,
  status TEXT NOT NULL,
  wall_ns INTEGER NOT NULL,
  tool TEXT,
  peak_bytes INTEGER,
  peak_scope TEXT,
  log TEXT,
  PRIMARY KEY (run_id, target)
) STRICT;
CREATE INDEX target_run_by_target ON target_run (target);
CREATE TABLE case_run (
  run_id TEXT NOT NULL REFERENCES run (id) ON DELETE CASCADE,
  target TEXT NOT NULL,
  whole INTEGER NOT NULL,
  case_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  status TEXT NOT NULL,
  duration_ns INTEGER,
  cpu_ns INTEGER,
  peak_bytes INTEGER,
  PRIMARY KEY (run_id, target, whole, case_id, attempt)
) STRICT;
CREATE INDEX case_run_by_case ON case_run (target, whole, case_id);
";

/// The table of one row per case and run that older builds write. It is made again, empty, once
/// its rows are packed.
macro_rules! keyed_case_rows {
    () => {
        "
CREATE TABLE keyed_case_run (
  run_id TEXT NOT NULL REFERENCES run (id) ON DELETE CASCADE,
  target TEXT NOT NULL,
  whole INTEGER NOT NULL,
  case_key TEXT NOT NULL,
  case_id TEXT NOT NULL,
  attempt INTEGER NOT NULL,
  status TEXT NOT NULL,
  duration_ns INTEGER,
  cpu_ns INTEGER,
  peak_bytes INTEGER,
  PRIMARY KEY (run_id, target, whole, case_key, attempt)
) STRICT;
"
    };
}

pub(crate) const KEYED_CASE_ROWS: &str = keyed_case_rows!();

// Existing case rows only hold a display ID, from which private identity cannot be recovered.
// The new table preserves their old schema for older readers, and uses keys for new runs.
const CASE_KEYS: &str = concat!(
    keyed_case_rows!(),
    "CREATE INDEX keyed_case_run_by_key ON keyed_case_run (target, whole, case_key);"
);

const CACHE_HITS: &str = "
CREATE TABLE cache_hit (
  project TEXT NOT NULL,
  target TEXT NOT NULL,
  lane TEXT NOT NULL,
  run_id TEXT NOT NULL,
  wall_ms INTEGER NOT NULL CHECK (wall_ms >= 0),
  PRIMARY KEY (project, run_id, target, lane)
) STRICT;
";

const ENGINE_DIGESTS: &str = "
CREATE TABLE engine_digest (
  stamp BLOB PRIMARY KEY NOT NULL CHECK (length(stamp) = 32),
  boot TEXT NOT NULL CHECK (length(boot) = 36),
  recorded_ns INTEGER NOT NULL CHECK (recorded_ns >= 0),
  digest BLOB NOT NULL CHECK (length(digest) = 32)
) STRICT;
";

const NATIVE_TIMINGS: &str = "
CREATE TABLE native_timing (
  sequence INTEGER PRIMARY KEY,
  project TEXT NOT NULL,
  unit TEXT NOT NULL,
  wall_ms INTEGER NOT NULL CHECK (wall_ms >= 0)
) STRICT;
CREATE INDEX native_timing_by_unit ON native_timing (project, unit, sequence DESC);
";

// Every row here is in a table of its own, so an older build neither reads nor prunes it: it would
// take a reused pass in `target_run` for a very fast run. A `_reason` says why the numbers beside
// it are unknown, and is null when they were measured.
const COMMANDS: &str = "
CREATE TABLE command_run (
  id TEXT PRIMARY KEY NOT NULL,
  project TEXT NOT NULL,
  started_ms INTEGER NOT NULL CHECK (started_ms > 0),
  command TEXT NOT NULL,
  worktree TEXT NOT NULL,
  commit_id TEXT,
  filter TEXT,
  fastgate TEXT NOT NULL,
  exit INTEGER NOT NULL,
  whole_ns INTEGER NOT NULL CHECK (whole_ns >= 0),
  waited_ns INTEGER,
  ready_ns INTEGER,
  built_ns INTEGER,
  tested_ns INTEGER,
  finished_ns INTEGER,
  parts_reason TEXT,
  wait_reason TEXT
) STRICT;
CREATE INDEX command_run_by_start ON command_run (started_ms);
CREATE TABLE command_target (
  command_id TEXT NOT NULL REFERENCES command_run (id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  target TEXT NOT NULL,
  status TEXT NOT NULL,
  start_ns INTEGER,
  end_ns INTEGER,
  wall_ns INTEGER NOT NULL,
  write_bytes INTEGER,
  write_source TEXT,
  write_reason TEXT,
  cpu_ns INTEGER,
  waiting_ns INTEGER,
  cpu_reason TEXT,
  build_ns INTEGER,
  test_ns INTEGER,
  lock_wait_ns INTEGER,
  phases_reason TEXT,
  placement TEXT,
  placement_reason TEXT,
  peak_bytes INTEGER,
  log TEXT,
  passed INTEGER,
  failed INTEGER,
  skipped INTEGER,
  not_run INTEGER,
  PRIMARY KEY (command_id, kind, target)
) STRICT;
CREATE TABLE command_reused (
  command_id TEXT NOT NULL REFERENCES command_run (id) ON DELETE CASCADE,
  target TEXT NOT NULL,
  origin TEXT NOT NULL,
  saved_ns INTEGER,
  PRIMARY KEY (command_id, target)
) STRICT;
CREATE TABLE failure_cause (
  project TEXT NOT NULL,
  cause_key TEXT NOT NULL,
  target TEXT NOT NULL,
  location TEXT,
  cause TEXT NOT NULL,
  first_ms INTEGER NOT NULL,
  last_ms INTEGER NOT NULL,
  PRIMARY KEY (project, cause_key)
) STRICT;
CREATE TABLE command_failure (
  command_id TEXT NOT NULL REFERENCES command_run (id) ON DELETE CASCADE,
  target TEXT NOT NULL,
  case_id TEXT NOT NULL,
  cause_key TEXT NOT NULL,
  status TEXT NOT NULL,
  why TEXT,
  same_cause INTEGER NOT NULL,
  same_cases TEXT NOT NULL,
  rerun TEXT,
  log TEXT,
  PRIMARY KEY (command_id, target, case_id)
) STRICT;
CREATE INDEX command_failure_by_cause ON command_failure (cause_key);
CREATE TABLE day_total (
  day TEXT NOT NULL,
  project TEXT NOT NULL,
  kind TEXT NOT NULL,
  target TEXT NOT NULL,
  worktree TEXT NOT NULL,
  runs INTEGER NOT NULL,
  failed INTEGER NOT NULL,
  reused INTEGER NOT NULL,
  wall_ns INTEGER NOT NULL,
  saved_ns INTEGER NOT NULL,
  saved_unknown INTEGER NOT NULL,
  write_bytes INTEGER NOT NULL,
  write_unknown INTEGER NOT NULL,
  cpu_ns INTEGER NOT NULL,
  cpu_unknown INTEGER NOT NULL,
  build_ns INTEGER NOT NULL,
  test_ns INTEGER NOT NULL,
  phases_unknown INTEGER NOT NULL,
  PRIMARY KEY (day, project, kind, target, worktree)
) STRICT;
CREATE TABLE disk_day (
  day TEXT NOT NULL,
  disk TEXT NOT NULL,
  bytes INTEGER NOT NULL,
  since_ms INTEGER NOT NULL,
  boot TEXT NOT NULL,
  counter INTEGER NOT NULL,
  read_ms INTEGER NOT NULL,
  partial INTEGER NOT NULL,
  PRIMARY KEY (day, disk)
) STRICT;
";

/// Step 9 names the days that have commands, so pruning counts days and trusts no date, and keeps
/// each disk's newest reading once instead of on every day.
const KEPT_DAYS: &str = "
CREATE TABLE command_day (day TEXT PRIMARY KEY NOT NULL) STRICT;
INSERT INTO command_day (day)
  SELECT day FROM day_total
  UNION SELECT date(started_ms / 1000, 'unixepoch', 'localtime') FROM command_run;
CREATE TABLE disk_last (
  disk TEXT PRIMARY KEY NOT NULL,
  day TEXT NOT NULL,
  boot TEXT NOT NULL,
  counter INTEGER NOT NULL,
  read_ms INTEGER NOT NULL
) STRICT;
INSERT OR REPLACE INTO disk_last (disk, day, boot, counter, read_ms)
  SELECT disk, day, boot, counter, read_ms FROM disk_day ORDER BY read_ms;
ALTER TABLE disk_day RENAME TO disk_day_before;
CREATE TABLE disk_day (
  disk TEXT NOT NULL,
  day TEXT NOT NULL,
  bytes INTEGER NOT NULL,
  since_ms INTEGER NOT NULL,
  partial INTEGER NOT NULL,
  PRIMARY KEY (disk, day)
) STRICT;
INSERT INTO disk_day (disk, day, bytes, since_ms, partial)
  SELECT disk, day, bytes, since_ms, partial FROM disk_day_before;
DROP TABLE disk_day_before;
";

/// Step 10 keeps how a command was asked for and what it was given. A row an older build writes has
/// none of it, which reads as not recorded.
const ASKED: &str = "
ALTER TABLE command_run ADD COLUMN args TEXT;
ALTER TABLE command_run ADD COLUMN wait_kind TEXT;
ALTER TABLE command_run ADD COLUMN edited TEXT;
ALTER TABLE command_run ADD COLUMN grant_bytes INTEGER;
";

/// When the newest changed file was saved, as a command started.
const SAVED: &str = "
ALTER TABLE command_run ADD COLUMN saved_ms INTEGER;
";

/// Who started a command: the kind, and an agent's name and the key of its session.
const STARTER: &str = "
ALTER TABLE command_run ADD COLUMN started_by TEXT;
ALTER TABLE command_run ADD COLUMN agent TEXT;
ALTER TABLE command_run ADD COLUMN agent_session TEXT;
";

/// Step 13 keeps a run's cases as one packed value per target, and their names once per target.
///
/// The trigger and the reference to `run` drop a run's values with its rows whichever build prunes
/// them. No query of any build uses the two dropped indexes. Their keys are random, so each run
/// wrote and pruned in as many of their pages as it had cases, which took longer than all the rest.
const CASE_SETS: &str = "
CREATE TABLE case_group (
  id INTEGER PRIMARY KEY,
  project TEXT NOT NULL,
  target TEXT NOT NULL,
  UNIQUE (project, target)
) STRICT;
CREATE TABLE case_name (
  group_id INTEGER NOT NULL REFERENCES case_group (id) ON DELETE CASCADE,
  number INTEGER NOT NULL,
  whole INTEGER NOT NULL,
  case_key TEXT NOT NULL,
  case_id TEXT NOT NULL,
  PRIMARY KEY (group_id, number)
) STRICT, WITHOUT ROWID;
CREATE TABLE case_set (
  run_id TEXT NOT NULL REFERENCES run (id) ON DELETE CASCADE,
  target TEXT NOT NULL,
  group_id INTEGER NOT NULL REFERENCES case_group (id),
  cases INTEGER NOT NULL,
  longest_ns INTEGER,
  failed INTEGER NOT NULL,
  packed BLOB NOT NULL,
  PRIMARY KEY (run_id, target)
) STRICT;
CREATE INDEX case_set_by_group ON case_set (group_id, cases);
CREATE TRIGGER case_set_of_a_pruned_target AFTER DELETE ON target_run BEGIN
  DELETE FROM case_set WHERE run_id = OLD.run_id AND target = OLD.target;
END;
DROP INDEX IF EXISTS keyed_case_run_by_key;
DROP INDEX IF EXISTS case_run_by_case;
";

/// Step 14 keeps the threads a command was granted and the memory each target held on average.
const MEANS: &str = "
ALTER TABLE command_run ADD COLUMN grant_threads INTEGER;
ALTER TABLE command_target ADD COLUMN average_bytes INTEGER;
";

/// Each suggestion of a project followed over the gates that refreshed its suggestions: when it
/// was first and last seen, how many refreshes held it and missed it since, and its status with
/// who set it. A person's status is kept here, not in the suggestions file, because it is a
/// choice no later refresh could make again.
const TRACKED: &str = "
CREATE TABLE suggestion (
  project TEXT NOT NULL,
  key TEXT NOT NULL,
  first_ms INTEGER NOT NULL,
  last_seen_ms INTEGER,
  seen INTEGER NOT NULL CHECK (seen >= 0),
  missing INTEGER NOT NULL CHECK (missing >= 0),
  status TEXT NOT NULL CHECK (status IN ('not-started', 'in-progress', 'fixed', 'dropped')),
  set_by TEXT CHECK (set_by IN ('person', 'fastgate')),
  set_ms INTEGER,
  PRIMARY KEY (project, key)
) STRICT;
";

/// The two numbers of a store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Schema {
    /// The last step applied; 0 for a store that is not set up yet.
    pub written: u32,
    /// The oldest schema that can use it; 0 for a store that is not set up yet.
    pub oldest: u32,
}

/// The store's two numbers, read in whatever transaction `conn` is in.
pub fn schema(conn: &Connection, path: &Path) -> fastgate_diag::Result<Schema> {
    let written = conn
        .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
        .map_err(|e| open_error(path, &e))?;
    if written == 0 {
        return Ok(Schema { written, oldest: 0 });
    }
    let oldest: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [OLDEST_KEY], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| open_error(path, &e))?;
    let oldest = oldest
        .and_then(|v| v.parse().ok())
        .filter(|o| (1..=written).contains(o))
        .ok_or_else(|| {
            Diagnostic::error(
                &code::STORE_OPEN,
                format!(
                    "{} has schema {written} but no valid `{OLDEST_KEY}` in its meta table",
                    path.display()
                ),
            )
            .boxed()
        })?;
    Ok(Schema { written, oldest })
}

/// An error unless a build whose last step is `known` can use a store in `found`.
pub fn check_usable(path: &Path, found: Schema, known: u32) -> fastgate_diag::Result<()> {
    if found.oldest <= known {
        return Ok(());
    }
    Err(Diagnostic::error(
        &code::NEWER_STORE,
        format!(
            "{} needs store schema {} or newer; this fastgate knows schemas up to {known}",
            path.display(),
            found.oldest
        ),
    )
    .at(Location::file(path))
    .boxed())
}

/// Applies every pending step in one write transaction. The schema is read again after the write
/// lock is taken, so two processes never apply a step twice, and a store a newer build set up that
/// this one can still use is left as it is.
pub(super) fn migrate(
    conn: &mut Connection,
    path: &Path,
    steps: &[Migration],
) -> fastgate_diag::Result<()> {
    let known = check_steps(steps)?;
    let found = schema(conn, path)?;
    check_usable(path, found, known)?;
    if found.written >= known {
        return Ok(());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| open_error(path, &e))?;
    let current = schema(&tx, path)?;
    check_usable(path, current, known)?;
    for step in steps.iter().filter(|s| s.version > current.written) {
        tx.execute_batch(step.sql)
            .and_then(|()| {
                tx.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    (OLDEST_KEY, step.oldest_usable.to_string()),
                )
            })
            .and_then(|_| tx.pragma_update(None, "user_version", step.version))
            .map_err(|e| open_error(path, &e))?;
    }
    // A setup step that fails is FG5010, not FG5012: its rollback leaves the store as it was, and
    // the next open tries the step again.
    tx.commit().map_err(|e| open_error(path, &e))
}

/// The last step's version, or an error if the steps are out of order or their minimum usable
/// schema goes backwards or names a future step.
pub(super) fn check_steps(steps: &[Migration]) -> fastgate_diag::Result<u32> {
    let mut oldest = 1;
    for (i, step) in steps.iter().enumerate() {
        let in_order = usize::try_from(step.version).ok() == Some(i + 1);
        let why = if !in_order {
            "is out of order"
        } else if step.oldest_usable < oldest || step.oldest_usable > step.version {
            "has an invalid minimum usable schema"
        } else {
            oldest = step.oldest_usable;
            continue;
        };
        return Err(Diagnostic::error(
            &fastgate_diag::codes::cli::INTERNAL,
            format!("store migration {} {why}", step.version),
        )
        .boxed());
    }
    Ok(steps.last().map_or(0, |s| s.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: &[Migration] = &[
        Migration {
            version: 1,
            sql: "CREATE TABLE meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL) STRICT;",
            oldest_usable: 1,
        },
        Migration {
            version: 2,
            sql: "CREATE TABLE a (x INTEGER) STRICT;",
            oldest_usable: 1,
        },
    ];

    fn at(conn: &Connection) -> Schema {
        schema(conn, Path::new("t")).expect("schema")
    }

    #[test]
    fn steps_apply_once_and_record_both_numbers() {
        let mut conn = Connection::open_in_memory().expect("open");
        assert_eq!(
            at(&conn),
            Schema {
                written: 0,
                oldest: 0
            }
        );
        migrate(&mut conn, Path::new("t"), &STEPS[..1]).expect("first");
        migrate(&mut conn, Path::new("t"), STEPS).expect("second");
        migrate(&mut conn, Path::new("t"), STEPS).expect("again");
        assert_eq!(
            at(&conn),
            Schema {
                written: 2,
                oldest: 1
            }
        );
    }

    #[test]
    fn an_older_build_uses_an_additive_newer_store_and_refuses_a_breaking_one() {
        let mut conn = Connection::open_in_memory().expect("open");
        migrate(&mut conn, Path::new("t"), STEPS).expect("newer build");
        migrate(&mut conn, Path::new("t"), &STEPS[..1]).expect("older build, additive");
        assert_eq!(at(&conn).written, 2, "an older build never steps back");
        conn.execute("UPDATE meta SET value = '2' WHERE key = ?1", [OLDEST_KEY])
            .expect("breaking");
        let d = migrate(&mut conn, Path::new("t"), &STEPS[..1]).expect_err("refused");
        assert_eq!(d.code.id, code::NEWER_STORE.id);
        assert!(d.location.is_some(), "the refusal names the store file");
    }

    #[test]
    fn a_failing_step_is_a_setup_error_and_leaves_the_store_as_it_was() {
        let mut conn = Connection::open_in_memory().expect("open");
        let broken = [Migration {
            sql: "CREATE TABLE meta (key TEXT) STRICT; THIS IS NOT SQL;",
            ..STEPS[0]
        }];
        let d = migrate(&mut conn, Path::new("t"), &broken).expect_err("a bad step");
        assert_eq!(d.code.id, code::STORE_OPEN.id);
        assert_eq!(at(&conn).written, 0, "rolled back whole");
    }

    #[test]
    fn steps_out_of_order_are_refused() {
        let gap = [Migration {
            version: 2,
            ..STEPS[1]
        }];
        assert!(check_steps(&gap).is_err());
        let too_new = [Migration {
            oldest_usable: 2,
            ..STEPS[0]
        }];
        assert!(check_steps(&too_new).is_err());
    }

    #[test]
    fn the_minimum_can_rise_and_cannot_fall() {
        let bumped = [
            STEPS[0],
            Migration {
                oldest_usable: 2,
                ..STEPS[1]
            },
        ];
        assert_eq!(check_steps(&bumped).expect("raised minimum"), 2);
        let lowered = [
            bumped[0],
            bumped[1],
            Migration {
                version: 3,
                ..STEPS[1]
            },
        ];
        let d = check_steps(&lowered).expect_err("the minimum fell");
        assert!(d.cause.contains("invalid minimum usable schema"));
    }
}
