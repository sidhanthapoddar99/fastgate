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

mod migrate;
pub(crate) mod peek;

pub use migrate::{MIGRATIONS, Migration, OLDEST_KEY, Schema, check_usable, schema as read_schema};

use crate::home::Home;
use crate::layout::Area;
use crate::regular::{self, Refused};
use fast_gate_diag::{Diagnostic, Location, codes::home as code};
use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a writer waits for its turn before the write fails.
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(60);

/// The most the `-wal` file keeps after a checkpoint, so one large write does not leave a large file.
const JOURNAL_SIZE_LIMIT: i64 = 64 << 20;

/// The store file's generation. A breaking schema change raises it, so the new build writes a new
/// file, `store-v<N>.sqlite`, beside the old one, and each build keeps its own.
pub const STORE_GENERATION: u32 = 1;

/// A store open for writing, migrated to the last step this build knows.
pub struct Store {
    conn: Connection,
    path: PathBuf,
    known: u32,
}

impl Store {
    /// Opens the home's store, creating and migrating it when needed.
    pub fn open(home: &Home) -> fast_gate_diag::Result<Self> {
        Self::open_at(&home.path(Area::Store), MIGRATIONS)
    }

    /// Opens the store at `path` with these migration steps.
    ///
    /// A store this build cannot use is refused after a read that changes nothing, so its files,
    /// including a killed writer's `-wal`, are left as they were.
    pub fn open_at(path: &Path, steps: &[Migration]) -> fast_gate_diag::Result<Self> {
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
        conn.busy_timeout(BUSY_TIMEOUT)
            .map_err(|e| open_error(path, &e))?;
        migrate::check_usable(path, migrate::schema(&conn, path)?, known)?;
        configure(&conn, path)?;
        migrate::migrate(&mut conn, path, steps)?;
        Ok(Self {
            conn,
            path: path.to_owned(),
            known,
        })
    }

    /// The store's two numbers now.
    pub fn schema(&self) -> fast_gate_diag::Result<Schema> {
        migrate::schema(&self.conn, &self.path)
    }

    /// Runs `write` in one write transaction: all of it commits, or none of it. The schema is
    /// checked inside the transaction first, so a store a newer build has made unusable to this
    /// one is never written.
    pub fn batch<T>(
        &mut self,
        write: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>,
    ) -> fast_gate_diag::Result<T> {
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
    pub fn open(path: &Path, steps: &[Migration]) -> fast_gate_diag::Result<Self> {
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
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let conn = Connection::open_with_flags(path, flags).map_err(|e| open_error(path, &e))?;
        conn.busy_timeout(BUSY_TIMEOUT)
            .map_err(|e| open_error(path, &e))?;
        let reader = Self {
            conn,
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

    pub fn schema(&self) -> fast_gate_diag::Result<Schema> {
        migrate::schema(&self.conn, &self.path)
    }

    /// The read-only connection, for queries.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

/// Whether the store file exists, refusing anything but a regular file, so a link put in its place
/// cannot send writes out of the home.
fn regular_store(path: &Path) -> fast_gate_diag::Result<bool> {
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
fn create_private(path: &Path) -> fast_gate_diag::Result<()> {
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

fn configure(conn: &Connection, path: &Path) -> fast_gate_diag::Result<()> {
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
        .and_then(|()| conn.pragma_update(None, "journal_size_limit", JOURNAL_SIZE_LIMIT))
        .map_err(|e| open_error(path, &e))
}

/// Switches to WAL mode. While several processes switch a new store at once, SQLite can answer
/// "busy" without its busy wait, so the switch is retried with a growing pause until
/// [`BUSY_TIMEOUT`], and the normal busy timeout is restored afterwards.
fn journal_mode_wal(conn: &Connection, path: &Path) -> fast_gate_diag::Result<String> {
    let result = retry_until(Instant::now() + BUSY_TIMEOUT, |left| {
        conn.busy_timeout(left)?;
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
    });
    conn.busy_timeout(BUSY_TIMEOUT)
        .and(result)
        .map_err(|e| open_error(path, &e))
}

/// Runs `attempt` with the time left until `deadline`, again after a growing pause while it answers
/// busy. The clock is read after each attempt, because the attempt itself may have waited, so no
/// pause and no attempt starts once the deadline has passed.
fn retry_until<T>(
    deadline: Instant,
    mut attempt: impl FnMut(Duration) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    let mut pause = Duration::from_millis(1);
    loop {
        let result = attempt(deadline.saturating_duration_since(Instant::now()));
        match result {
            Err(e) if is_busy(&e) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left <= pause {
                    return Err(e);
                }
                std::thread::sleep(pause);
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
mod tests {
    use super::*;

    fn count(path: &Path) -> u32 {
        Reader::open(path, MIGRATIONS)
            .expect("reader")
            .connection()
            .query_row("SELECT count(*) FROM meta", [], |r| r.get(0))
            .expect("count")
    }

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
        assert_eq!(failed.expect_err("duplicate").code.id, code::STORE_WRITE.id);
        assert_eq!(count(&path), 11, "ten rows and the oldest usable schema");
    }

    #[test]
    fn the_store_is_private_in_wal_mode_at_the_last_schema() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("s.sqlite");
        let store = Store::open_at(&path, MIGRATIONS).expect("open");
        let mode: String = store
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .expect("mode");
        assert_eq!(mode, "wal");
        let last = Schema {
            written: 1,
            oldest: 1,
        };
        assert_eq!(store.schema().expect("schema"), last);
        assert_eq!(
            Reader::open(&path, MIGRATIONS)
                .expect("reader")
                .schema()
                .expect("s"),
            last
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let m = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(m, 0o600);
        }
    }

    #[test]
    fn a_reader_cannot_write() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("s.sqlite");
        drop(Store::open_at(&path, MIGRATIONS).expect("open"));
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        assert!(
            reader
                .connection()
                .execute("INSERT INTO meta VALUES ('x', 'y')", [])
                .is_err()
        );
    }

    /// Marks the store as needing schema `oldest`, as a breaking build would.
    fn break_store(path: &Path, oldest: u32) {
        let conn = Connection::open(path).expect("open");
        conn.execute(
            "UPDATE meta SET value = ?1 WHERE key = ?2",
            (oldest.to_string(), OLDEST_KEY),
        )
        .expect("break");
        conn.pragma_update(None, "user_version", oldest)
            .expect("version");
    }

    #[test]
    fn a_stale_handle_stops_writing_once_a_newer_build_breaks_the_store() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("s.sqlite");
        let mut stale = Store::open_at(&path, MIGRATIONS).expect("open");
        break_store(&path, 2);
        let d = stale
            .batch(|tx| tx.execute("INSERT INTO meta VALUES ('late', 'v')", []))
            .expect_err("refused");
        assert_eq!(d.code.id, code::NEWER_STORE.id);
        assert!(Reader::open(&path, MIGRATIONS).is_err());
    }

    #[test]
    fn a_retry_never_starts_after_its_deadline() {
        let busy = || {
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            )
        };
        let deadline = Instant::now() + Duration::from_millis(40);
        let mut late = 0;
        let result: rusqlite::Result<()> = retry_until(deadline, |left| {
            if Instant::now() >= deadline {
                late += 1;
            }
            std::thread::sleep(left.min(Duration::from_millis(15)));
            Err(busy())
        });
        assert!(result.is_err());
        assert_eq!(late, 0, "an attempt started after the deadline");
        assert!(Instant::now() < deadline + Duration::from_millis(20));
        let locked = rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_LOCKED),
            None,
        );
        assert!(!is_busy(&locked), "locked is not retried");
    }

    #[test]
    fn a_store_with_no_schema_is_not_set_up_to_a_reader() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("s.sqlite");
        std::fs::write(&path, b"").expect("empty");
        let d = Reader::open(&path, MIGRATIONS).err().expect("not set up");
        assert_eq!(d.code.id, code::STORE_NOT_SET_UP.id);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_or_a_folder_in_the_stores_place_is_refused() {
        let dir = tempfile::tempdir().expect("temp");
        let outside = dir.path().join("outside.sqlite");
        drop(Store::open_at(&outside, MIGRATIONS).expect("a real store"));
        let link = dir.path().join("s.sqlite");
        std::os::unix::fs::symlink(&outside, &link).expect("link");
        assert!(Store::open_at(&link, MIGRATIONS).is_err());
        assert!(Reader::open(&link, MIGRATIONS).is_err());
        let folder = dir.path().join("f.sqlite");
        std::fs::create_dir(&folder).expect("mkdir");
        let d = Store::open_at(&folder, MIGRATIONS).err().expect("a folder");
        assert!(d.cause.contains("a folder"), "{}", d.cause);
    }

    #[test]
    fn a_refused_store_left_by_a_killed_writer_keeps_its_wal() {
        let dir = tempfile::tempdir().expect("temp");
        let live = dir.path().join("live.sqlite");
        let copy = dir.path().join("s.sqlite");
        let mut writer = Store::open_at(&live, MIGRATIONS).expect("open");
        writer
            .batch(|tx| {
                tx.execute("INSERT INTO meta VALUES ('k', 'v')", [])?;
                tx.execute("UPDATE meta SET value = '2' WHERE key = ?1", [OLDEST_KEY])?;
                tx.pragma_update(None, "user_version", 2)
            })
            .expect("a newer build's write");
        // Copy the files while the writer is open: what a killed writer leaves.
        for suffix in ["", "-wal", "-shm"] {
            std::fs::copy(peek::side(&live, suffix), peek::side(&copy, suffix)).expect("copy");
        }
        drop(writer);
        let wal = || std::fs::read(peek::side(&copy, "-wal")).expect("the -wal is still there");
        let db = || std::fs::read(&copy).expect("db");
        let (wal_before, db_before) = (wal(), db());
        assert!(!wal_before.is_empty());
        let d = Store::open_at(&copy, MIGRATIONS).err().expect("refused");
        assert_eq!(d.code.id, code::NEWER_STORE.id);
        assert_eq!(
            wal(),
            wal_before,
            "the refusal checkpointed or changed the -wal"
        );
        assert_eq!(db(), db_before, "the refusal wrote to the store");
    }

    #[test]
    fn the_wal_is_capped_after_a_checkpoint() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("s.sqlite");
        let store = Store::open_at(&path, MIGRATIONS).expect("open");
        let limit: i64 = store
            .conn
            .pragma_query_value(None, "journal_size_limit", |r| r.get(0))
            .expect("pragma");
        assert_eq!(limit, JOURNAL_SIZE_LIMIT);
    }

    #[test]
    fn a_newer_store_is_refused_before_its_journal_mode_changes() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("s.sqlite");
        {
            let mut conn = Connection::open(&path).expect("open");
            migrate::migrate(&mut conn, &path, MIGRATIONS).expect("migrate");
        }
        break_store(&path, 2);
        let mode = || -> String {
            Connection::open(&path)
                .expect("open")
                .pragma_query_value(None, "journal_mode", |r| r.get(0))
                .expect("mode")
        };
        assert_eq!(mode(), "delete");
        let d = Store::open_at(&path, MIGRATIONS).err().expect("refused");
        assert_eq!(d.code.id, code::NEWER_STORE.id);
        assert_eq!(
            mode(),
            "delete",
            "refusing must not switch the store to WAL"
        );
    }
}
