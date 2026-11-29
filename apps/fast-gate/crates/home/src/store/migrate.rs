//! The store's schema, versioned with SQLite's `user_version` and migrated forward only. The pending
//! steps run in order inside one write transaction with their version bumps, so a crash mid-way
//! leaves the store at the version it had, and two processes never apply one step twice.

use super::{open_error, write_error};
use fast_gate_diag::{Diagnostic, codes::home as code};
use rusqlite::{Connection, TransactionBehavior};
use std::path::Path;

/// One schema step: the SQL that takes the store from `version - 1` to `version`.
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub sql: &'static str,
}

/// The store's schema steps, in order. Append a step to change the schema; never edit or remove one
/// that has shipped, because stores on other machines already ran it. Each later owner adds its own
/// tables here: timings, the cache index, audits.
pub const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: "CREATE TABLE meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL) STRICT;",
}];

/// The schema version of the store on `conn`.
pub fn version(conn: &Connection, path: &Path) -> fast_gate_diag::Result<u32> {
    conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
        .map_err(|e| open_error(path, &e))
}

/// Brings the store up to the last step of `steps`.
pub fn migrate(
    conn: &mut Connection,
    path: &Path,
    steps: &[Migration],
) -> fast_gate_diag::Result<()> {
    let target = check_steps(steps)?;
    if version(conn, path)? == target {
        return Ok(());
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| open_error(path, &e))?;
    // Another process may have migrated between the first read and the lock.
    let current = version(&tx, path)?;
    if current > target {
        return Err(newer(path, current, target));
    }
    for step in steps.iter().filter(|s| s.version > current) {
        tx.execute_batch(step.sql)
            .and_then(|()| tx.pragma_update(None, "user_version", step.version))
            .map_err(|e| write_error(path, &e))?;
    }
    tx.commit().map_err(|e| write_error(path, &e))?;
    Ok(())
}

/// An error unless a store at `current` is one these steps know.
pub fn check_known(path: &Path, current: u32, steps: &[Migration]) -> fast_gate_diag::Result<()> {
    let target = check_steps(steps)?;
    if current > target {
        return Err(newer(path, current, target));
    }
    Ok(())
}

fn newer(path: &Path, current: u32, target: u32) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NEWER_STORE,
        format!(
            "{} has schema version {current}; this fast-gate knows versions up to {target}",
            path.display()
        ),
    ))
}

/// The last version of the steps, which must number 1, 2, 3 … with no gap.
fn check_steps(steps: &[Migration]) -> fast_gate_diag::Result<u32> {
    for (i, step) in steps.iter().enumerate() {
        if usize::try_from(step.version).ok() != Some(i + 1) {
            return Err(Box::new(Diagnostic::error(
                &fast_gate_diag::codes::cli::INTERNAL,
                format!("store migration {} is out of order", step.version),
            )));
        }
    }
    Ok(steps.last().map_or(0, |s| s.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEPS: &[Migration] = &[
        Migration {
            version: 1,
            sql: "CREATE TABLE a (x INTEGER) STRICT;",
        },
        Migration {
            version: 2,
            sql: "ALTER TABLE a ADD COLUMN y TEXT;",
        },
    ];

    #[test]
    fn steps_apply_once_and_in_order() {
        let mut conn = Connection::open_in_memory().expect("open");
        let p = Path::new(":memory:");
        migrate(&mut conn, p, &STEPS[..1]).expect("step 1");
        assert_eq!(version(&conn, p).expect("v"), 1);
        migrate(&mut conn, p, STEPS).expect("step 2");
        migrate(&mut conn, p, STEPS).expect("again, nothing to do");
        assert_eq!(version(&conn, p).expect("v"), 2);
        conn.execute("INSERT INTO a (x, y) VALUES (1, 'b')", [])
            .expect("both columns exist");
    }

    #[test]
    fn a_newer_store_is_refused() {
        let mut conn = Connection::open_in_memory().expect("open");
        let p = Path::new(":memory:");
        migrate(&mut conn, p, STEPS).expect("both");
        let d = migrate(&mut conn, p, &STEPS[..1]).expect_err("newer");
        assert_eq!(d.code.id, code::NEWER_STORE.id);
    }

    #[test]
    fn a_failed_step_leaves_the_version_the_store_had() {
        let mut conn = Connection::open_in_memory().expect("open");
        let p = Path::new(":memory:");
        let broken = [
            STEPS[0],
            Migration {
                version: 2,
                sql: "THIS IS NOT SQL;",
            },
        ];
        assert!(migrate(&mut conn, p, &broken).is_err());
        assert_eq!(version(&conn, p).expect("v"), 0);
    }

    #[test]
    fn steps_with_a_gap_are_refused() {
        let gap = [STEPS[1]];
        assert!(check_steps(&gap).is_err());
    }
}
