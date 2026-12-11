//! What each child process does. Every child prints `waiting`, then waits behind a barrier, the
//! `go` file beside the home, so all of them start at once; then it prints each step it finishes.

use super::payload::payload;
use super::{GO, KILLED, KILLED_ROUNDS, PROJECTS, ROUNDS, ROWS, SHARED_PROJECT, VICTIM_ROWS};
use fastgate_analytics::Store;
use fastgate_analytics::store::{MIGRATIONS, Migration};
use fastgate_base::fs::atomic;
use fastgate_store::{Area, Home, Located, ProjectId, Source};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) fn home_at(root: &Path) -> Home {
    let located = Located {
        path: root.to_owned(),
        source: Source::Variable,
    };
    Home::open(&located).expect("the home opens")
}

/// A project's cache folder, by its path alone: reading it creates nothing.
pub(crate) fn project_path(root: &Path, project: &str) -> PathBuf {
    let id = ProjectId::explicit(project).expect("id");
    Area::Cache.path(root).join(id.folder_name())
}

fn project_dir(home: &Home, project: &str) -> PathBuf {
    let id = ProjectId::explicit(project).expect("id");
    home.project_dir(Area::Cache, &id).expect("project dir").0
}

/// Prints one line and flushes it, so the parent sees it at once.
pub(crate) fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// Says `waiting`, then waits for the parent's `go` file beside `root`, for at most a minute.
pub(crate) fn barrier(root: &Path) {
    say("waiting");
    let go = root.with_file_name(GO);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !go.exists() {
        assert!(Instant::now() < deadline, "no go signal within a minute");
        std::thread::sleep(Duration::from_micros(100));
    }
}

/// Writer `n`: its own file in its project, the one contended file, and one batch of rows a round.
/// Each row's value names the writer and the round, so a reader can count each batch in one query.
/// A writer the parent will kill loops far longer, so it is always in the middle of its loop when
/// the kill comes.
pub(crate) fn writer(root: &Path, n: u32) {
    let rounds = if KILLED.contains(&n) {
        KILLED_ROUNDS
    } else {
        ROUNDS
    };
    barrier(root);
    let home = home_at(root);
    let own = project_dir(&home, PROJECTS[n as usize % PROJECTS.len()]);
    let shared = project_dir(&home, SHARED_PROJECT);
    let mut store = Store::open(&home).expect("the store opens");
    for round in 0..rounds {
        let bytes = payload(n, round);
        let _ = atomic::write(&own.join(format!("writer-{n}.bin")), &bytes).expect("own file");
        let _ = atomic::write(&shared.join("contended.bin"), &bytes).expect("contended file");
        store
            .batch(|tx| {
                for row in 0..ROWS {
                    tx.execute(
                        "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                        [format!("w{n}-{round}-{row}"), format!("w{n}-r{round}")],
                    )?;
                }
                Ok(())
            })
            .expect("a batch");
        say(&format!("round {round}"));
    }
}

/// Writes one whole file, then, inside a store transaction big enough that SQLite spills its
/// uncommitted pages into the WAL, stops in the middle of replacing the file. The WAL's size is taken
/// first inside the transaction, under the write lock, where no other writer can add to it, so the
/// growth it reports is the victim's own. The parent kills it there.
pub(crate) fn victim(root: &Path) {
    barrier(root);
    let home = home_at(root);
    let path = project_dir(&home, SHARED_PROJECT).join("victim.bin");
    let _ = atomic::write(&path, &payload(super::VICTIM, 0)).expect("first version");
    let wal = PathBuf::from(format!("{}-wal", home.path(Area::Store).display()));
    let size = || std::fs::metadata(&wal).map_or(0, |m| m.len());
    let mut store = Store::open(&home).expect("the store opens");
    let _never = store.batch(|tx| {
        let baseline = size();
        tx.pragma_update(None, "cache_size", 8)?;
        let filler = "v".repeat(2048);
        for row in 0..VICTIM_ROWS {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                [format!("victim-{row}"), filler.clone()],
            )?;
        }
        let grown = size().saturating_sub(baseline);
        let _ = atomic::write_with(&path, |f| {
            let next = payload(super::VICTIM, 1);
            f.write_all(&next[..next.len() / 2])?;
            f.sync_all()?;
            say(&format!("mid-write {grown}"));
            std::thread::sleep(Duration::from_secs(120));
            f.write_all(&next[next.len() / 2..])
        });
        Ok(())
    });
}

/// Opens a fresh home and its store, saying each step, then writes one row. The parent kills some
/// openers early, inside `Home::open`, the switch to WAL or the migration.
pub(crate) fn opener(root: &Path, n: u32) {
    barrier(root);
    let home = home_at(root);
    say("home");
    let mut store = Store::open(&home).expect("the store opens");
    say("store");
    store
        .batch(|tx| tx.execute("INSERT INTO meta VALUES (?1, 'opener')", [format!("o{n}")]))
        .expect("a row");
    say("done");
}

/// Rows of the committer's one large transaction.
pub(crate) const COMMIT_ROWS: u32 = 2000;

/// Writes about 4 MiB in one transaction and says `commit` just before it commits. The parent kills
/// it a few milliseconds later, inside the commit or just after.
pub(crate) fn committer(root: &Path) {
    let home = home_at(root);
    let mut store = Store::open(&home).expect("the store opens");
    say("ready");
    let filler = "c".repeat(2048);
    let _ = store.batch(|tx| {
        for row in 0..COMMIT_ROWS {
            tx.execute(
                "INSERT INTO meta VALUES (?1, ?2)",
                [format!("c{row}"), filler.clone()],
            )?;
        }
        say("commit");
        Ok(())
    });
    say("done");
}

/// The steps of a newer build: one more step that adds a table and one row in it.
pub(crate) const UPGRADE: &[Migration] = &[
    MIGRATIONS[0],
    Migration {
        version: 2,
        sql: "CREATE TABLE upgraded (n INTEGER NOT NULL) STRICT; INSERT INTO upgraded VALUES (1);",
        oldest_usable: 1,
    },
];

/// Opens the store at `path`, an old one, as a newer build, so it upgrades it.
pub(crate) fn upgrader(path: &Path) {
    barrier(path);
    drop(Store::open_at(path, UPGRADE).expect("the upgrade"));
    say("done");
}
