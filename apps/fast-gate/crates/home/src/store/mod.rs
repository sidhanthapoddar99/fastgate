//! The store: `store.sqlite` in the home, for timings, the cache index and audits.
//!
//! SQLite in WAL mode lets many processes read while one writes, and a reader never sees a write
//! that has not committed. Writers take turns: each waits up to [`BUSY_TIMEOUT`] for the lock, so
//! callers collect their rows and write them in one [`Store::batch`], one transaction, rather than
//! one at a time.

mod migrate;

pub use migrate::{MIGRATIONS, Migration};

use crate::home::Home;
use crate::layout::Area;
use fast_gate_diag::{Diagnostic, Location, codes::home as code};
use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a write waits for another process's write to finish. Fifteen runs writing batches at
/// once wait milliseconds; a minute only turns a hung writer into an error.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Store {
    conn: Connection,
    path: PathBuf,
}

impl Store {
    /// Opens the home's store, creating and migrating it on first use.
    pub fn open(home: &Home) -> fast_gate_diag::Result<Self> {
        Self::open_at(&home.path(Area::Store), MIGRATIONS)
    }

    /// Opens the store at `path` and brings its schema up to the last of `steps`.
    pub fn open_at(path: &Path, steps: &[Migration]) -> fast_gate_diag::Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut conn =
            Connection::open_with_flags(path, flags).map_err(|e| open_error(path, &e))?;
        configure(&conn, path)?;
        migrate::migrate(&mut conn, path, steps)?;
        Ok(Self {
            conn,
            path: path.to_owned(),
        })
    }

    /// Opens the store at `path` to read only. It is never created or migrated, and a newer schema
    /// than `steps` know is refused.
    pub fn open_read_only(path: &Path, steps: &[Migration]) -> fast_gate_diag::Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags).map_err(|e| open_error(path, &e))?;
        conn.busy_timeout(BUSY_TIMEOUT)
            .map_err(|e| open_error(path, &e))?;
        let store = Self {
            conn,
            path: path.to_owned(),
        };
        migrate::check_known(path, store.schema_version()?, steps)?;
        Ok(store)
    }

    /// The schema version, SQLite's `user_version`.
    pub fn schema_version(&self) -> fast_gate_diag::Result<u32> {
        migrate::version(&self.conn, &self.path)
    }

    /// Runs `write` in one write transaction and commits it. Any error rolls the whole batch back,
    /// so the store holds all of it or none of it.
    pub fn batch<T>(
        &mut self,
        write: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> fast_gate_diag::Result<T> {
        let path = self.path.clone();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| write_error(&path, &e))?;
        let value = write(&tx).map_err(|e| write_error(&path, &e))?;
        tx.commit().map_err(|e| write_error(&path, &e))?;
        Ok(value)
    }

    /// The connection, for reads.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

/// WAL mode, the busy timeout, and `synchronous = NORMAL`: in WAL mode a crash of the process or
/// the machine never corrupts the store, and a power cut can lose only the last commits.
fn configure(conn: &Connection, path: &Path) -> fast_gate_diag::Result<()> {
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|e| open_error(path, &e))?;
    let mode = journal_mode_wal(conn, path)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(Box::new(
            Diagnostic::error(
                &code::STORE_OPEN,
                format!(
                    "{} could not use WAL mode; SQLite kept `{mode}`",
                    path.display()
                ),
            )
            .at(Location::file(path)),
        ));
    }
    conn.pragma_update(None, "synchronous", "NORMAL")
        .and_then(|()| conn.pragma_update(None, "foreign_keys", "ON"))
        .map_err(|e| open_error(path, &e))
}

/// Switches the store to WAL mode and returns the mode SQLite reports. While another process
/// switches a new store at the same moment, SQLite can answer "database is locked" at once instead
/// of waiting, so a busy answer is retried, with a growing pause, until [`BUSY_TIMEOUT`].
fn journal_mode_wal(conn: &Connection, path: &Path) -> fast_gate_diag::Result<String> {
    let deadline = Instant::now() + BUSY_TIMEOUT;
    let mut pause = Duration::from_millis(1);
    loop {
        match conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0)) {
            Ok(mode) => return Ok(mode),
            Err(e) if is_busy(&e) && Instant::now() < deadline => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(50));
            }
            Err(e) => return Err(open_error(path, &e)),
        }
    }
}

fn is_busy(e: &rusqlite::Error) -> bool {
    matches!(
        e.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

pub(crate) fn open_error(path: &Path, e: &rusqlite::Error) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::STORE_OPEN,
            format!("{} could not be opened: {e}", path.display()),
        )
        .at(Location::file(path)),
    )
}

pub(crate) fn write_error(path: &Path, e: &rusqlite::Error) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::STORE_WRITE,
            format!("a write to {} failed: {e}", path.display()),
        )
        .at(Location::file(path)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_commits_whole_or_not_at_all() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("s.sqlite");
        let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
        store
            .batch(|tx| {
                for i in 0..10 {
                    tx.execute("INSERT INTO meta VALUES (?1, 'v')", [format!("k{i}")])?;
                }
                Ok(())
            })
            .expect("batch");
        let failed = store.batch(|tx| {
            tx.execute("INSERT INTO meta VALUES ('k99', 'v')", [])?;
            tx.execute("INSERT INTO meta VALUES ('k0', 'duplicate')", [])
        });
        assert_eq!(
            failed.expect_err("duplicate key").code.id,
            code::STORE_WRITE.id
        );
        let n: u32 = store
            .connection()
            .query_row("SELECT count(*) FROM meta", [], |r| r.get(0))
            .expect("count");
        assert_eq!(n, 10);
    }

    #[test]
    fn the_store_is_in_wal_mode_at_the_last_version() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("s.sqlite");
        let store = Store::open_at(&path, MIGRATIONS).expect("open");
        let mode: String = store
            .connection()
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .expect("mode");
        assert_eq!(mode, "wal");
        let last = MIGRATIONS.last().map_or(0, |m| m.version);
        assert_eq!(store.schema_version().expect("version"), last);
        let ro = Store::open_read_only(&path, MIGRATIONS).expect("read only");
        assert_eq!(ro.schema_version().expect("version"), last);
        assert!(
            Store::open_read_only(&path, &[]).is_err(),
            "newer than no steps"
        );
    }
}
