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
        written: LAST,
        oldest: MIGRATIONS.last().expect("last migration").oldest_usable,
    };
    assert_eq!(store.schema().expect("schema"), last);
    assert_eq!(
        Reader::open(&path, MIGRATIONS).expect("reader").schema(),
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

#[test]
fn a_snapshot_read_does_not_see_a_write_made_during_it() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("s.sqlite");
    let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    let rows = |r: &Reader| -> u32 {
        r.connection()
            .query_row("SELECT count(*) FROM meta", [], |row| row.get(0))
            .expect("count")
    };
    let before = rows(&reader);
    let (first, second) = reader
        .in_one_snapshot(|r| {
            let first = rows(r);
            store
                .batch(|tx| {
                    tx.execute("INSERT INTO meta VALUES ('between', 'v')", [])
                        .map(drop)
                })
                .expect("write between two reads");
            Ok((first, rows(r)))
        })
        .expect("snapshot");
    assert_eq!((first, second), (before, before));
    assert_eq!(rows(&reader), before + 1, "a later read sees the write");
}

/// Marks the store as needing schema `oldest`, as a breaking build would.
/// The last schema this build knows, and one a newer build would write.
const LAST: u32 = MIGRATIONS.len() as u32;
const NEWER: u32 = LAST + 1;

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
    break_store(&path, NEWER);
    let d = stale
        .batch(|tx| tx.execute("INSERT INTO meta VALUES ('late', 'v')", []))
        .expect_err("refused");
    assert_eq!(d.code.id, code::NEWER_STORE.id);
    assert!(Reader::open(&path, MIGRATIONS).is_err());
}

#[test]
fn target_completion_migration_refuses_pre_completion_readers_and_writers() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("s.sqlite");
    let older = &MIGRATIONS[..3];
    let mut stale = Store::open_at(&path, older).expect("pre-completion writer");
    Reader::open(&path, older).expect("pre-completion reader");

    let writer = Store::open_at(&path, &MIGRATIONS[..4]).expect("migrated store");
    let schema = writer.schema().expect("migrated schema");
    assert_eq!((schema.written, schema.oldest), (4, 4));
    assert_eq!(
        Reader::open(&path, older)
            .err()
            .expect("old reader")
            .code
            .id,
        code::NEWER_STORE.id
    );
    assert_eq!(
        Store::open_at(&path, older)
            .err()
            .expect("old writer")
            .code
            .id,
        code::NEWER_STORE.id
    );
    let d = stale
        .batch(|tx| tx.execute("INSERT INTO meta VALUES ('late', 'v')", []))
        .expect_err("old writer already open before migration");
    assert_eq!(d.code.id, code::NEWER_STORE.id);
}

#[test]
fn a_retry_never_starts_after_its_deadline() {
    let clock = std::cell::Cell::new(Duration::from_millis(40));
    let mut attempts = Vec::new();
    let result: rusqlite::Result<()> = retry(
        || clock.get(),
        |_| clock.set(Duration::ZERO),
        |left| {
            attempts.push(left);
            Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            ))
        },
    );
    assert!(is_busy(&result.expect_err("busy after backoff")));
    assert_eq!(attempts, [Duration::from_millis(40)]);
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

/// A read that must change nothing makes no side file, and refuses what the ordinary reader does.
#[test]
fn an_immutable_reader_makes_no_side_file_and_keeps_the_readers_refusals() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("s.sqlite");
    drop(Store::open_at(&path, MIGRATIONS).expect("open"));
    let names = || {
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .expect("list")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into())
            .collect();
        names.sort();
        names
    };
    assert_eq!(names(), ["s.sqlite"]);
    let reader = Reader::open_immutable(&path, MIGRATIONS).expect("immutable");
    assert_eq!(reader.schema().written, LAST);
    drop(reader);
    assert_eq!(names(), ["s.sqlite"], "an immutable read made a side file");

    let missing = dir.path().join("missing.sqlite");
    assert!(Reader::open_immutable(&missing, MIGRATIONS).is_err());
    assert!(!missing.exists());
    break_store(&path, NEWER);
    let d = Reader::open_immutable(&path, MIGRATIONS)
        .err()
        .expect("newer");
    assert_eq!(d.code.id, code::NEWER_STORE.id);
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
            tx.execute(
                "UPDATE meta SET value = ?1 WHERE key = ?2",
                (NEWER.to_string(), OLDEST_KEY),
            )?;
            tx.pragma_update(None, "user_version", NEWER)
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
    break_store(&path, NEWER);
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

#[test]
fn a_store_from_before_the_runs_filter_column_is_left_alone_and_never_written() {
    let dir = tempfile::tempdir().expect("temp");
    let home = fastgate_store::Home::fixture(dir.path().join("h"));
    // Unreleased builds wrote schema 2 without `run.filter` into `store-v1.sqlite`.
    let old = home.root().join("store-v1.sqlite");
    let conn = rusqlite::Connection::open(&old).expect("old");
    conn.execute_batch(
        "CREATE TABLE meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL) STRICT;
         INSERT INTO meta VALUES ('oldest_usable_schema', '1');
         CREATE TABLE run (id TEXT PRIMARY KEY NOT NULL, project TEXT NOT NULL) STRICT;
         PRAGMA user_version = 2;",
    )
    .expect("old schema");
    drop(conn);
    let store = Store::open(&home).expect("store");
    let has_filter: bool = store
        .conn
        .query_row(
            "SELECT count(*) FROM pragma_table_info('run') WHERE name = 'filter'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .expect("columns")
        == 1;
    assert!(has_filter, "the store in use has the runs' filter column");
    let columns: i64 = rusqlite::Connection::open(&old)
        .expect("old")
        .query_row("SELECT count(*) FROM pragma_table_info('run')", [], |r| {
            r.get(0)
        })
        .expect("old columns");
    assert_eq!(columns, 2, "the old store is left as it was");
}

#[test]
fn the_store_file_names_its_generation() {
    assert_eq!(
        Area::Store.name(),
        format!("store-v{STORE_GENERATION}.sqlite")
    );
}

#[test]
fn a_mostly_empty_file_gives_its_room_back_and_a_busy_store_is_left_as_it_is() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
    let pages = |store: &Store| -> i64 {
        let read = |row: &rusqlite::Row<'_>| row.get(0);
        (store.conn.pragma_query_value(None, "page_count", read)).expect("pages")
    };
    store
        .batch(|tx| {
            tx.execute_batch(
                "CREATE TABLE large (x BLOB) STRICT;
                 INSERT INTO large VALUES (zeroblob(20 * 1024 * 1024));
                 DROP TABLE large;",
            )
        })
        .expect("a large value comes and goes");
    let full = pages(&store);
    let mut other = Store::open_at(&path, MIGRATIONS).expect("another writer");
    let writing = other
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .expect("it holds the lock");
    let at = std::time::Instant::now();
    store.tidy(|_| panic!("the lock is taken"));
    assert!(at.elapsed() < BUSY_TIMEOUT / 4, "it does not wait");
    assert_eq!(pages(&store), full);
    drop(writing);
    store.tidy(|_| Ok(()));
    assert!(pages(&store) < full / 10);
    assert!(full > 5_000);
}

#[test]
fn a_dump_hands_every_row_of_every_table_and_leaves_blobs_out() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("s.sqlite");
    let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
    store
        .connection_mut()
        .execute_batch(
            "CREATE TABLE zz_export (n INTEGER, x REAL, t TEXT, b BLOB, e);
             INSERT INTO zz_export VALUES (7, 1.5, 'word', x'00ff', NULL);",
        )
        .expect("a table of every kind");
    drop(store);
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    let mut seen = Vec::new();
    let dumped = reader
        .dump(&mut |table, row| {
            seen.push((table.to_owned(), row));
            Ok(())
        })
        .expect("dump");
    assert_eq!(dumped.rows, seen.len() as u64);
    // A blob's bytes cannot be scrubbed, so only that one was there is told.
    assert_eq!(dumped.blobs, 1);
    assert!(seen.iter().any(|(t, _)| t == "meta"), "{seen:?}");
    let ours: Vec<_> = seen.iter().filter(|(t, _)| t == "zz_export").collect();
    assert_eq!(
        ours[0].1,
        serde_json::json!({"n": 7, "x": 1.5, "t": "word", "b": null, "e": null})
    );
}

/// Each file in `folder` with its length, so a read that made or changed one shows.
fn listing(folder: &Path) -> Vec<(String, u64)> {
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .expect("folder")
        .flatten()
        .map(|e| {
            let len = e.metadata().map_or(0, |m| m.len());
            (e.file_name().to_string_lossy().into_owned(), len)
        })
        .collect();
    files.sort();
    files
}

fn rows_in(reader: &Reader, table: &str) -> usize {
    let mut rows = 0;
    reader
        .dump(&mut |name, _| {
            rows += usize::from(name == table);
            Ok(())
        })
        .expect("dump");
    rows
}

#[test]
fn a_snapshot_reads_the_rows_still_in_the_log_and_makes_nothing_beside_the_store() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("s.sqlite");
    let mut store = Store::open_brief_at(&path, BUSY_TIMEOUT).expect("open");
    store
        .connection_mut()
        .execute_batch("CREATE TABLE zz_snap (n INTEGER); INSERT INTO zz_snap VALUES (1);")
        .expect("rows");
    drop(store);
    let before = listing(dir.path());
    assert!(
        before
            .iter()
            .any(|(name, len)| name.ends_with("-wal") && *len > 0),
        "a brief writer leaves its rows in the log: {before:?}"
    );
    let snapshot = Reader::snapshot(&path, MIGRATIONS).expect("snapshot");
    assert_eq!(rows_in(snapshot.reader(), "zz_snap"), 1);
    drop(snapshot);
    assert_eq!(listing(dir.path()), before);
}

#[test]
fn a_snapshot_of_a_store_with_no_log_makes_no_side_file() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("s.sqlite");
    let mut store = Store::open_at(&path, MIGRATIONS).expect("open");
    store
        .connection_mut()
        .execute_batch("CREATE TABLE zz_snap (n INTEGER); INSERT INTO zz_snap VALUES (1);")
        .expect("rows");
    drop(store);
    let before = listing(dir.path());
    assert_eq!(
        before.len(),
        1,
        "a closed store keeps its main file alone: {before:?}"
    );
    let snapshot = Reader::snapshot(&path, MIGRATIONS).expect("snapshot");
    assert_eq!(rows_in(snapshot.reader(), "zz_snap"), 1);
    assert_eq!(listing(dir.path()), before);
}

#[test]
fn a_plain_reader_of_a_store_with_no_log_would_make_side_files() {
    // Why the export reads a snapshot: SQLite makes the log's side files for a reader in WAL mode.
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("s.sqlite");
    drop(Store::open_at(&path, MIGRATIONS).expect("open"));
    let before = listing(dir.path());
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    rows_in(&reader, "meta");
    assert_ne!(listing(dir.path()), before);
}

#[cfg(unix)]
#[test]
fn a_snapshot_s_copy_is_private_from_its_start_whatever_the_umask() {
    // The umask belongs to the whole process, which a test must not change under its siblings,
    // so the copy is made in a child of this test binary.
    let test = "store::tests::a_snapshot_s_copy_is_private_from_its_start_whatever_the_umask";
    if std::env::var_os("FG_TEST_SNAPSHOT_UMASK").is_some() {
        return snapshot_under_an_ordinary_umask();
    }
    let mut child = std::process::Command::new(std::env::current_exe().expect("this test"));
    child
        .args(["--exact", test, "--test-threads=1"])
        .env("FG_TEST_SNAPSHOT_UMASK", "1");
    let out = fastgate_base::launch::output(&mut child).expect("the child");
    let said = String::from_utf8_lossy(&out.stdout);
    // A name that matches no test also ends with success, so the count proves the child ran it.
    assert!(out.status.success() && said.contains("1 passed"), "{said}");
}

#[cfg(unix)]
fn snapshot_under_an_ordinary_umask() {
    use nix::sys::stat::{Mode, umask};
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("s.sqlite");
    let mut store = Store::open_brief_at(&path, BUSY_TIMEOUT).expect("open");
    store
        .connection_mut()
        .execute_batch("CREATE TABLE zz_snap (n INTEGER); INSERT INTO zz_snap VALUES (1);")
        .expect("rows");
    drop(store);
    // An ordinary account's umask, under which a plain new file can be read by everyone.
    let before = umask(Mode::from_bits_truncate(0o022));
    let snapshot = Reader::snapshot(&path, MIGRATIONS);
    umask(before);
    let snapshot = snapshot.expect("snapshot");
    let mode = |p: &Path| std::fs::metadata(p).expect("meta").permissions().mode() & 0o777;
    assert_eq!(mode(snapshot.folder()), 0o700);
    let files: Vec<_> = std::fs::read_dir(snapshot.folder())
        .expect("copy")
        .flatten()
        .map(|e| e.path())
        .collect();
    assert!(files.len() >= 2, "the main file and its log: {files:?}");
    for file in files {
        assert_eq!(mode(&file), 0o600, "{}", file.display());
    }
}
