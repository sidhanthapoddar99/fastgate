//! The store: `store-v<generation>.sqlite` in the home, for timings, the cache index and audits.
//!
//! SQLite in WAL mode lets many processes read while one writes, and a reader never sees a write
//! that has not committed. Writers take turns: each waits up to [`BUSY_TIMEOUT`] for the lock, so
//! callers collect their rows and write them in one [`Store::batch`], one transaction, rather than
//! one at a time.
//!
//! A [`Store`] writes; a [`Reader`] only reads, on a connection SQLite opened read-only. The schema
//! is checked before any setup that persists, such as the switch to WAL, and again inside every
//! write transaction, so a process that opened the store before a newer build made it unusable to
//! it stops writing instead of writing in a format it does not know.

#[cfg(target_os = "linux")]
pub mod engine;
mod migrate;
pub(crate) mod peek;

pub(crate) use migrate::{
    CASE_KEYS_SCHEMA, COMPLETION_SCHEMA, NATIVE_TIMINGS_SCHEMA, TIMINGS_SCHEMA,
};
pub use migrate::{MIGRATIONS, Migration, OLDEST_KEY, Schema, check_usable, schema as read_schema};

use crate::home::Home;
use crate::layout::Area;
use crate::project::ProjectId;
use crate::regular::{self, Refused};
use fastgate_diag::{Diagnostic, Location, codes::home as code};
use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a writer waits for its turn before the write fails.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(60);

/// The most the `-wal` file keeps after a checkpoint, so one large write does not leave a large file.
const JOURNAL_SIZE_LIMIT: i64 = 64 << 20;

/// The store file's generation. A new generation uses a separate file, `store-v<N>.sqlite`.
/// Generation 2 leaves behind the unreleased stores whose schema 2 had no `run.filter` column.
pub const STORE_GENERATION: u32 = 2;

/// A store open for writing, migrated to the last step this build knows.
pub struct Store {
    conn: Connection,
    path: PathBuf,
    known: u32,
}

impl Store {
    /// Opens the home's store, creating and migrating it when needed.
    pub fn open(home: &Home) -> fastgate_diag::Result<Self> {
        Self::open_at(&home.path(Area::Store), MIGRATIONS)
    }

    /// Opens the store at `path` with these migration steps.
    ///
    /// A store this build cannot use is refused after a read that changes nothing, so its files,
    /// including a killed writer's `-wal`, are left as they were.
    pub fn open_at(path: &Path, steps: &[Migration]) -> fastgate_diag::Result<Self> {
        Self::open_at_wait(path, steps, BUSY_TIMEOUT)
    }

    fn open_at_wait(
        path: &Path,
        steps: &[Migration],
        wait: Duration,
    ) -> fastgate_diag::Result<Self> {
        let known = migrate::check_steps(steps)?;
        if regular_store(path)? {
            if let Ok(found) = peek::peek(path) {
                migrate::check_usable(path, found, known)?;
            }
        } else {
            create_private(path)?;
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let mut conn =
            Connection::open_with_flags(path, flags).map_err(|e| open_error(path, &e))?;
        conn.busy_timeout(wait).map_err(|e| open_error(path, &e))?;
        migrate::check_usable(path, migrate::schema(&conn, path)?, known)?;
        configure(&conn, path, wait)?;
        migrate::migrate(&mut conn, path, steps)?;
        Ok(Self {
            conn,
            path: path.to_owned(),
            known,
        })
    }

    /// The store's two numbers now.
    pub fn schema(&self) -> fastgate_diag::Result<Schema> {
        migrate::schema(&self.conn, &self.path)
    }

    /// Record the measured wall time represented by one credited target hit.
    pub fn record_cache_hit(
        &mut self,
        project: &ProjectId,
        run_id: &str,
        target: &str,
        lane: &str,
        wall_ms: u64,
    ) -> fastgate_diag::Result<()> {
        self.batch(|tx| {
            let wall_ms = i64::try_from(wall_ms)
                .map_err(|why| rusqlite::Error::ToSqlConversionFailure(Box::new(why)))?;
            tx.execute(
                "INSERT INTO cache_hit (project, run_id, target, lane, wall_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (project, run_id, target, lane) DO NOTHING",
                rusqlite::params![project.as_str(), run_id, target, lane, wall_ms],
            )?;
            Ok(())
        })
    }

    /// Runs `write` in one write transaction: all of it commits, or none of it. The schema is
    /// checked inside the transaction first, so a store a newer build has made unusable to this
    /// one is never written.
    pub fn batch<T>(
        &mut self,
        write: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> fastgate_diag::Result<T> {
        let path = self.path.clone();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| write_error(&path, &e))?;
        migrate::check_usable(&path, migrate::schema(&tx, &path)?, self.known)?;
        let value = write(&tx).map_err(|e| write_error(&path, &e))?;
        tx.commit().map_err(|e| write_error(&path, &e))?;
        Ok(value)
    }
}

/// A store open only for reading: SQLite refuses every write on its connection.
pub struct Reader {
    conn: Connection,
    path: PathBuf,
}

impl Reader {
    /// Opens the store at `path` read-only. It never creates or migrates the store, refuses one
    /// this build cannot use, and reports one with no schema yet as not set up. In WAL mode SQLite
    /// needs the store's `-shm` file, and creates it when the folder allows.
    pub fn open(path: &Path, steps: &[Migration]) -> fastgate_diag::Result<Self> {
        Self::open_wait(path, steps, BUSY_TIMEOUT)
    }

    /// Open for reading with a caller-selected bound on lock waits.
    pub fn open_wait(
        path: &Path,
        steps: &[Migration],
        wait: Duration,
    ) -> fastgate_diag::Result<Self> {
        Self::checked(path, steps, |path| {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW;
            let conn =
                Connection::open_with_flags(path, flags).map_err(|e| open_error(path, &e))?;
            conn.busy_timeout(wait).map_err(|e| open_error(path, &e))?;
            Ok(conn)
        })
    }

    /// Opens the store's main file read-only as unchangeable, for a read that must change nothing
    /// under the home: SQLite takes no lock and makes no `-wal` or `-shm` file. It sees only what a
    /// checkpoint has copied into the main file, so a row still in the write-ahead log reads as
    /// absent, and a checkpoint running meanwhile can make a read fail or see a mix of pages. Use
    /// it only where a missing or wrong row costs a recomputation and never a wrong answer.
    pub fn open_immutable(path: &Path, steps: &[Migration]) -> fastgate_diag::Result<Self> {
        Self::checked(path, steps, |path| {
            peek::immutable(path).map_err(|why| {
                Box::new(
                    Diagnostic::error(
                        &code::STORE_OPEN,
                        format!("{} could not be opened unchanged: {why}", path.display()),
                    )
                    .at(Location::file(path)),
                )
            })
        })
    }

    /// Opens a regular store file with `connect`, then refuses a store with no schema yet or one
    /// this build cannot use.
    fn checked(
        path: &Path,
        steps: &[Migration],
        connect: impl FnOnce(&Path) -> fastgate_diag::Result<Connection>,
    ) -> fastgate_diag::Result<Self> {
        let known = migrate::check_steps(steps)?;
        if !regular_store(path)? {
            return Err(open_error(
                path,
                &rusqlite::Error::SqliteFailure(
                    rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
                    Some("there is no store file".into()),
                ),
            ));
        }
        let reader = Self {
            conn: connect(path)?,
            path: path.to_owned(),
        };
        let found = reader.schema()?;
        if found.written == 0 {
            return Err(Box::new(
                Diagnostic::error(
                    &code::STORE_NOT_SET_UP,
                    format!("{} holds no schema yet", path.display()),
                )
                .at(Location::file(path)),
            ));
        }
        migrate::check_usable(path, found, known)?;
        Ok(reader)
    }

    pub fn schema(&self) -> fastgate_diag::Result<Schema> {
        migrate::schema(&self.conn, &self.path)
    }

    /// The read-only connection, for queries.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// A mutable handle to the read-only connection, for connection-local query controls.
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Runs `read` in one read transaction. Every query in it sees the store as it stood at the
    /// first one, so a run written meanwhile, with the prune that follows it, is wholly in or
    /// wholly out, and readings taken together cannot disagree.
    pub fn in_one_snapshot<T>(
        &self,
        read: impl FnOnce(&Self) -> fastgate_diag::Result<T>,
    ) -> fastgate_diag::Result<T> {
        let snapshot = self.conn.unchecked_transaction().map_err(|e| {
            Box::new(
                Diagnostic::error(
                    &code::STORE_OPEN,
                    format!("a read of the store could not begin: {e}"),
                )
                .at(Location::file(&self.path)),
            )
        })?;
        let out = read(self);
        // Ending it rolls back, which for a read changes nothing.
        drop(snapshot);
        out
    }

    /// Each project's credited cache hits and the wall time they stand for, in milliseconds.
    /// `None` for a store set up before hits were kept, so no hits is never read as zero.
    pub fn cache_hits(
        &self,
    ) -> fastgate_diag::Result<Option<std::collections::BTreeMap<String, (u64, u64)>>> {
        if self.schema()?.written < CACHE_HITS_SCHEMA {
            return Ok(None);
        }
        let read = || -> rusqlite::Result<Vec<(String, i64, i64)>> {
            let mut stmt = self.conn.prepare(
                "SELECT project, count(*), sum(wall_ms) FROM cache_hit GROUP BY project",
            )?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            rows.collect()
        };
        let rows = read().map_err(|e| {
            Box::new(
                Diagnostic::error(
                    &code::STORE_OPEN,
                    format!("reading cache hits from the store failed: {e}"),
                )
                .at(Location::file(&self.path)),
            )
        })?;
        let count = |n: i64| u64::try_from(n).unwrap_or(0);
        Ok(Some(
            rows.into_iter()
                .map(|(project, hits, ms)| (project, (count(hits), count(ms))))
                .collect(),
        ))
    }
}

/// The schema step that created the `cache_hit` table.
const CACHE_HITS_SCHEMA: u32 = 5;

/// Whether the store file exists, refusing anything but a regular file, so a link put in its place
/// cannot send writes out of the home.
fn regular_store(path: &Path) -> fastgate_diag::Result<bool> {
    regular::absent_or_regular(path).map_err(|refused| {
        let why = match refused {
            Refused::NotRegular(what) => format!("it is {what}, not a regular file"),
            Refused::TooLong => "it could not be read".to_owned(),
            Refused::Failed(e) => e.to_string(),
        };
        Box::new(
            Diagnostic::error(
                &code::STORE_OPEN,
                format!("{} could not be opened: {why}", path.display()),
            )
            .at(Location::file(path)),
        )
    })
}

/// Creates the store file empty and private to its owner (mode 0600 on Unix), never through a
/// link. Another process that created it first is fine, when what it made is a regular file.
/// SQLite gives its `-wal` and `-shm` files the store's mode.
fn create_private(path: &Path) -> fastgate_diag::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => regular_store(path).map(drop),
        Err(e) => Err(Box::new(
            Diagnostic::error(
                &code::STORE_OPEN,
                format!("{} could not be created: {e}", path.display()),
            )
            .at(Location::file(path)),
        )),
    }
}

fn configure(conn: &Connection, path: &Path, wait: Duration) -> fastgate_diag::Result<()> {
    let mode = journal_mode_wal(conn, path, wait)?;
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
        .and_then(|()| conn.pragma_update(None, "journal_size_limit", JOURNAL_SIZE_LIMIT))
        .map_err(|e| open_error(path, &e))
}

/// Several processes switching a new store to WAL can receive a busy result without a wait.
/// Retry within the caller's wait budget, then restore it for later SQLite operations.
fn journal_mode_wal(
    conn: &Connection,
    path: &Path,
    wait: Duration,
) -> fastgate_diag::Result<String> {
    let result = retry_until(Instant::now() + wait, |left| {
        conn.busy_timeout(left)?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
    });
    conn.busy_timeout(wait)
        .and(result)
        .map_err(|e| open_error(path, &e))
}

/// Runs `attempt` with the time left until `deadline`, again after a growing pause while it answers
/// busy. The clock is read after each busy attempt and again after backoff. Neither an attempt
/// nor a scheduled pause can grant a retry past the deadline.
fn retry_until<T>(
    deadline: Instant,
    attempt: impl FnMut(Duration) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    retry(
        || deadline.saturating_duration_since(Instant::now()),
        std::thread::sleep,
        attempt,
    )
}

fn retry<T>(
    remaining: impl Fn() -> Duration,
    mut sleep: impl FnMut(Duration),
    mut attempt: impl FnMut(Duration) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    let mut pause = Duration::from_millis(1);
    let mut left = remaining();
    loop {
        match attempt(left) {
            Err(e) if is_busy(&e) => {
                if remaining() <= pause {
                    return Err(e);
                }
                sleep(pause);
                left = remaining();
                if left.is_zero() {
                    return Err(e);
                }
                pause = (pause * 2).min(Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

/// SQLite's "busy": another connection holds a lock that a wait can outlast. "Locked" is a conflict
/// inside one connection or one shared cache, which no wait resolves, so it is not retried.
fn is_busy(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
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
mod tests;
