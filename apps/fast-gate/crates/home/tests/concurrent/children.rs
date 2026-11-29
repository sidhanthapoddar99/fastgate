//! What each child process does. Every child waits behind a barrier, the `go` file, so all of them
//! open the fresh home at once.

use super::payload::payload;
use super::{GO, PROJECTS, ROUNDS, ROWS, SHARED_PROJECT, VICTIM_ROWS};
use fast_gate_home::{Area, Home, Located, ProjectId, Source, Store, atomic};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MID_WRITE: &str = "mid-write";

pub fn home_at(root: &Path) -> Home {
    let located = Located {
        path: root.to_owned(),
        source: Source::Variable,
    };
    Home::open(&located).expect("the home opens")
}

pub fn project_dir(home: &Home, project: &str) -> PathBuf {
    let id = ProjectId::explicit(project).expect("id");
    home.project_dir(Area::Cache, &id).expect("project dir").0
}

/// Waits for the parent's `go` file, for at most a minute.
pub fn barrier(root: &Path) {
    let go = root.with_file_name(GO);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !go.exists() {
        assert!(Instant::now() < deadline, "no go signal within a minute");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Writer `n`: its own file in its project, the one contended file, and one batch of rows a round.
/// Each row's value names the writer, so a reader can count one writer's rows in one query.
pub fn writer(root: &Path, n: u32) {
    barrier(root);
    let home = home_at(root);
    let own = project_dir(&home, PROJECTS[n as usize % PROJECTS.len()]);
    let shared = project_dir(&home, SHARED_PROJECT);
    let mut store = Store::open(&home).expect("the store opens");
    for round in 0..ROUNDS {
        let bytes = payload(n, round);
        let _ = atomic::write(&own.join(format!("writer-{n}.bin")), &bytes).expect("own file");
        let _ = atomic::write(&shared.join("contended.bin"), &bytes).expect("contended file");
        store
            .batch(|tx| {
                for row in 0..ROWS {
                    tx.execute(
                        "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                        [format!("w{n}-{round}-{row}"), format!("w{n}")],
                    )?;
                }
                Ok(())
            })
            .expect("a batch");
    }
}

/// Writes one whole file, then, inside a store transaction big enough that SQLite spills its
/// uncommitted pages into the WAL, stops in the middle of replacing the file. It reports the WAL's
/// size on stdout, and the parent kills it there.
pub fn victim(root: &Path) {
    barrier(root);
    let home = home_at(root);
    let path = project_dir(&home, SHARED_PROJECT).join("victim.bin");
    let _ = atomic::write(&path, &payload(99, 0)).expect("first version");
    let wal = PathBuf::from(format!("{}-wal", home.path(Area::Store).display()));
    let mut store = Store::open(&home).expect("the store opens");
    let _never = store.batch(|tx| {
        tx.pragma_update(None, "cache_size", 8)?;
        let filler = "v".repeat(2048);
        for row in 0..VICTIM_ROWS {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                [format!("victim-{row}"), filler.clone()],
            )?;
        }
        let wal_bytes = std::fs::metadata(&wal).map_or(0, |m| m.len());
        let _ = atomic::write_with(&path, |f| {
            let next = payload(99, 1);
            f.write_all(&next[..next.len() / 2])?;
            f.sync_all()?;
            println!("{MID_WRITE} {wal_bytes}");
            std::io::stdout().flush()?;
            std::thread::sleep(Duration::from_secs(120));
            f.write_all(&next[next.len() / 2..])
        });
        Ok(())
    });
}
