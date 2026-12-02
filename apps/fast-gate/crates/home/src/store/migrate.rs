//! The store's schema: forward-only steps, each applied once, in order, in one write transaction.
//!
//! The store carries two numbers: `user_version`, the schema written, and the `meta` row
//! [`OLDEST_KEY`], the minimum schema a build must know to use the store. An additive step only
//! raises the written schema. A step can also raise the minimum when older builds would misread
//! existing data after the migration. A build whose last known step is below that minimum refuses
//! to open the store or start a write.

use super::open_error;
use fast_gate_diag::{Diagnostic, Location, codes::home as code};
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

/// Every step, oldest first. Step 1 creates `meta`, where the oldest usable schema lives.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: "CREATE TABLE meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL) STRICT;",
        oldest_usable: 1,
    },
    Migration {
        version: 2,
        sql: TIMINGS,
        oldest_usable: 1,
    },
    Migration {
        version: 3,
        sql: CASE_KEYS,
        oldest_usable: 1,
    },
    Migration {
        version: 4,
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
        version: 7,
        sql: NATIVE_TIMINGS,
        oldest_usable: 4,
    },
    Migration {
        version: 8,
        sql: NATIVE_LOOKUPS,
        oldest_usable: 4,
    },
];

/// Step 2: the time of every run, every target in it and every test case in it, which
/// `fast-gate-timings` writes and reads. A run belongs to one project; its targets and cases go
/// with it when it is pruned.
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

// Existing case rows only hold a display ID, from which private identity cannot be recovered.
// The new table preserves their old schema for older readers, and uses keys for new runs.
const CASE_KEYS: &str = "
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
CREATE INDEX keyed_case_run_by_key ON keyed_case_run (target, whole, case_key);
";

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

const NATIVE_LOOKUPS: &str = "
CREATE TABLE native_lookup (
  sequence INTEGER PRIMARY KEY,
  project TEXT NOT NULL,
  unit TEXT NOT NULL,
  worktree TEXT NOT NULL,
  wall_ms INTEGER CHECK (wall_ms >= 0)
) STRICT;
CREATE INDEX native_lookup_by_unit ON native_lookup (project, unit, sequence DESC);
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
pub fn schema(conn: &Connection, path: &Path) -> fast_gate_diag::Result<Schema> {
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
            Box::new(Diagnostic::error(
                &code::STORE_OPEN,
                format!(
                    "{} has schema {written} but no valid `{OLDEST_KEY}` in its meta table",
                    path.display()
                ),
            ))
        })?;
    Ok(Schema { written, oldest })
}

/// An error unless a build whose last step is `known` can use a store in `found`.
pub fn check_usable(path: &Path, found: Schema, known: u32) -> fast_gate_diag::Result<()> {
    if found.oldest <= known {
        return Ok(());
    }
    Err(Box::new(
        Diagnostic::error(
            &code::NEWER_STORE,
            format!(
                "{} needs store schema {} or newer; this fast-gate knows schemas up to {known}",
                path.display(),
                found.oldest
            ),
        )
        .at(Location::file(path)),
    ))
}

/// Applies every pending step in one write transaction. The schema is read again after the write
/// lock is taken, so two processes never apply a step twice, and a store a newer build set up that
/// this one can still use is left as it is.
pub fn migrate(
    conn: &mut Connection,
    path: &Path,
    steps: &[Migration],
) -> fast_gate_diag::Result<()> {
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
pub fn check_steps(steps: &[Migration]) -> fast_gate_diag::Result<u32> {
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
        return Err(Box::new(Diagnostic::error(
            &fast_gate_diag::codes::cli::INTERNAL,
            format!("store migration {} {why}", step.version),
        )));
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
