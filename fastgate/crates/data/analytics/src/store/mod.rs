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

mod dump;
mod import;
mod migrate;
pub(crate) mod peek;
mod snapshot;
mod stamp;

pub use dump::Dumped;
pub use import::{COMMAND_TABLES, Import};
pub(crate) use migrate::{
    ASKED_SCHEMA, BUILDS_SCHEMA, CASE_KEYS_SCHEMA, CASE_SETS_SCHEMA, COMMANDS_SCHEMA,
    COMPLETION_SCHEMA, GRAPH_SCHEMA, HOLDERS_SCHEMA, KEYED_CASE_ROWS, MEANS_SCHEMA,
    NATIVE_TIMINGS_SCHEMA, OVERLAP_SCHEMA, RECORDS_SCHEMA, SAVED_SCHEMA, SHORT_ID_SCHEMA,
    STARTER_SCHEMA, SUMMARIES_SCHEMA, TEST_TIMES_SCHEMA, TIMINGS_SCHEMA, TRACKED_SCHEMA,
    UNITS_SCHEMA, WAITS_SCHEMA, WHY_RAN_SCHEMA, WIDTHS_SCHEMA,
};
pub use migrate::{MIGRATIONS, Migration, OLDEST_KEY, Schema, check_usable, schema as read_schema};
pub use snapshot::Snapshot;
pub use stamp::StoreStamp;

use fastgate_base::fs::mapped;
use fastgate_base::fs::regular::{self, Refused};
use fastgate_diag::{Code, Diagnostic, Location, codes::home as code};
use fastgate_store::Area;
use fastgate_store::Home;
use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a writer waits for its turn before the write fails.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(60);

/// The longest write-ahead log a brief writer leaves behind, about 25 commands.
const LONGEST_LOG: u64 = 1 << 20;

/// The most the `-wal` file keeps after a checkpoint, so one large write does not leave a large file.
const JOURNAL_SIZE_LIMIT: i64 = 64 << 20;

/// The least empty room in the file worth giving back, and the most rows, in bytes, to write again
/// for it.
const EMPTY_WORTH_GIVING: u64 = 16 << 20;
const MOST_REWRITTEN: u64 = 32 << 20;

/// The store file's generation. A new generation uses a separate file, `store-v<N>.sqlite`.
/// Generation 2 leaves behind the unreleased stores whose schema 2 had no `run.filter` column.
pub const STORE_GENERATION: u32 = 2;

/// A store open for writing, migrated to the last step this build knows.
pub struct Store {
    conn: Connection,
    path: PathBuf,
    known: u32,
    /// How long a write waits for another writer.
    wait: Duration,
}

impl Store {
    /// Opens the home's store, creating and migrating it when needed.
    pub fn open(home: &Home) -> fastgate_diag::Result<Self> {
        Self::open_at(&home.path(Area::Store), MIGRATIONS)
    }

    /// As [`Store::open`], for a command that ends when its rows are kept: it gives up on another
    /// writer after `wait`, and its rows stay in the write-ahead log when it closes. Copying them
    /// into the store waits for the disk three times, behind whatever a build just wrote. Every
    /// opener reads the log first, so one that has grown past [`LONGEST_LOG`] is copied after all.
    pub fn open_brief(home: &Home, wait: Duration) -> fastgate_diag::Result<Self> {
        Self::open_brief_at(&home.path(Area::Store), wait)
    }

    pub(crate) fn open_brief_at(path: &Path, wait: Duration) -> fastgate_diag::Result<Self> {
        let log = std::fs::metadata(peek::side(path, "-wal")).map_or(0, |log| log.len());
        let store = Self::open_at_wait(path, MIGRATIONS, wait)?;
        store
            .conn
            .set_db_config(
                DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                log < LONGEST_LOG,
            )
            .map_err(|e| open_error(path, &e))?;
        Ok(store)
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
        room(path, &code::STORE_OPEN, "opened")?;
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
            wait,
        })
    }

    /// The last step this store was opened with. Its writes use only what the steps up to it made,
    /// so a store opened with fewer steps writes as the build those steps stand for.
    pub(crate) fn known(&self) -> u32 {
        self.known
    }

    /// The store's two numbers now.
    pub fn schema(&self) -> fastgate_diag::Result<Schema> {
        migrate::schema(&self.conn, &self.path)
    }

    /// Runs `write` in one write transaction: all of it commits, or none of it. The schema is
    /// checked inside the transaction first, so a store a newer build has made unusable to this
    /// one is never written.
    pub fn batch<T>(
        &mut self,
        write: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> fastgate_diag::Result<T> {
        let path = self.path.clone();
        room(&path, &code::STORE_WRITE, "written")?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| write_error(&path, &e))?;
        migrate::check_usable(&path, migrate::schema(&tx, &path)?, self.known)?;
        let value = write(&tx).map_err(|e| write_error(&path, &e))?;
        tx.commit().map_err(|e| write_error(&path, &e))?;
        Ok(value)
    }

    /// Does housekeeping: `write` in one write transaction, then the file's empty room goes back
    /// to the disk. No answer depends on it, so it never waits for another writer, and what fails
    /// now is left for a later command.
    pub(crate) fn tidy(&mut self, write: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<()>) {
        if self.conn.busy_timeout(Duration::ZERO).is_ok() {
            let _ = self.batch(write);
            self.give_back_room();
        }
        let _ = self.conn.busy_timeout(self.wait);
    }

    /// Gives empty pages back when most of a large file is empty and what is left is small enough
    /// to write again at once. Any other room stays in the file, where later rows use it.
    fn give_back_room(&self) {
        let number = |name: &str| {
            let read = |row: &rusqlite::Row<'_>| row.get::<_, i64>(0);
            let number = self.conn.pragma_query_value(None, name, read).ok();
            number.and_then(|n| u64::try_from(n).ok()).unwrap_or(0)
        };
        let page = number("page_size");
        let empty = number("freelist_count") * page;
        let used = (number("page_count") * page).saturating_sub(empty);
        if empty < EMPTY_WORTH_GIVING.max(used) || used > MOST_REWRITTEN {
            return;
        }
        let _ = (self.conn.pragma_update(None, "temp_store", "MEMORY"))
            .and_then(|()| self.conn.execute_batch("VACUUM"));
    }

    /// The connection, for a look before a write.
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    /// The write connection, so a test can watch what SQLite compiles on it.
    #[cfg(test)]
    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// A store open only for reading: SQLite refuses every write on its connection.
pub struct Reader {
    conn: Connection,
    path: PathBuf,
    /// The schema read once at open, which every query picks its form by.
    schema: Schema,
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
            room(path, &code::STORE_OPEN, "opened")?;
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
                Diagnostic::io(&code::STORE_OPEN, path, "opened unchanged", &why)
                    .at(Location::file(path))
                    .boxed()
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
        let conn = connect(path)?;
        let found = migrate::schema(&conn, path)?;
        if found.written == 0 {
            return Err(Diagnostic::error(
                &code::STORE_NOT_SET_UP,
                format!("{} holds no schema yet", path.display()),
            )
            .at(Location::file(path))
            .boxed());
        }
        migrate::check_usable(path, found, known)?;
        Ok(Self {
            conn,
            path: path.to_owned(),
            schema: found,
        })
    }

    /// The store's two numbers as they stood when this reader opened. Every query picks its form
    /// by them, so a store that a writer migrates while the reader is open is still read in its
    /// older form: its history comes out as an older build reads it, and a query of what a step
    /// removed fails with an error.
    pub fn schema(&self) -> Schema {
        self.schema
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
    /// wholly out, and readings taken together cannot disagree. Inside another one, `read` sees
    /// what that one sees.
    pub fn in_one_snapshot<T>(
        &self,
        read: impl FnOnce(&Self) -> fastgate_diag::Result<T>,
    ) -> fastgate_diag::Result<T> {
        if !self.conn.is_autocommit() {
            return read(self);
        }
        let snapshot = self.conn.unchecked_transaction().map_err(|e| {
            Diagnostic::error(
                &code::STORE_OPEN,
                format!("a read of the store could not begin: {e}"),
            )
            .at(Location::file(&self.path))
            .boxed()
        })?;
        let out = read(self);
        // Ending it rolls back, which for a read changes nothing.
        drop(snapshot);
        out
    }
}

/// Refuses the store at `path` while a write to its `-shm` file, which SQLite maps, could end this
/// process. A read writes there too.
fn room(path: &Path, code: &'static Code, what: &str) -> fastgate_diag::Result<()> {
    match path.parent().and_then(mapped::refused) {
        None => Ok(()),
        Some(full) => Err(Diagnostic::io(code, path, what, &full)
            .at(Location::file(path))
            .boxed()),
    }
}

/// Whether the store file exists, refusing anything but a regular file, so a link put in its place
/// cannot send writes out of the home.
fn regular_store(path: &Path) -> fastgate_diag::Result<bool> {
    regular::absent_or_regular(path).map_err(|refused| {
        let why = match refused {
            Refused::NotRegular(what) => format!("it is {what}, not a regular file"),
            Refused::TooLong => "it could not be read".to_owned(),
            Refused::Failed(e) => e.to_string(),
        };
        Diagnostic::io(&code::STORE_OPEN, path, "opened", &why)
            .at(Location::file(path))
            .boxed()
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
        Err(e) => Err(Diagnostic::io(&code::STORE_OPEN, path, "created", &e)
            .at(Location::file(path))
            .boxed()),
    }
}

fn configure(conn: &Connection, path: &Path, wait: Duration) -> fastgate_diag::Result<()> {
    let mode = journal_mode_wal(conn, path, wait)?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(Diagnostic::error(
            &code::STORE_OPEN,
            format!(
                "{} could not use WAL mode; SQLite kept `{mode}`",
                path.display()
            ),
        )
        .at(Location::file(path))
        .boxed());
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
    Diagnostic::io(&code::STORE_OPEN, path, "opened", e)
        .at(Location::file(path))
        .boxed()
}

pub(crate) fn write_error(path: &Path, e: &rusqlite::Error) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::STORE_WRITE,
        format!("a write to {} failed: {e}", path.display()),
    )
    .at(Location::file(path))
    .boxed()
}

#[cfg(test)]
mod tests;
