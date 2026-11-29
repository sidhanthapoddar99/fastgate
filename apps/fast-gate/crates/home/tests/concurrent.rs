//! Many processes share one home: 15 writers open a fresh home at once, each replacing its own file
//! and one shared file and writing batches to the store, while one more process is killed in the
//! middle of a file write and a store transaction. A reader checks every file and the store the
//! whole time. No read may see half a file, half a batch or a broken store.
//!
//! The processes are this test binary run again with `child_process` selected, so no extra binary
//! is needed.

use fast_gate_home::{
    Area, Home, Located, ProjectId, Reader, Source, Store, atomic, store::MIGRATIONS,
};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WRITERS: u32 = 15;
const ROUNDS: u32 = 20;
const ROWS: u32 = 25;
/// Rows the killed process inserts and never commits. Not a multiple of `ROWS`, so a reader that
/// saw them would see a count no whole set of batches makes.
const VICTIM_ROWS: u32 = 7;
const ROLE: &str = "FG_TEST_ROLE";
const ID: &str = "FG_TEST_ID";
const ROOT: &str = "FG_TEST_HOME";
const MID_WRITE: &str = "mid-write";

fn home_at(root: &Path) -> Home {
    let located = Located {
        path: root.to_owned(),
        source: Source::Variable,
    };
    Home::open(&located).expect("the home opens")
}

fn project_dir(home: &Home) -> PathBuf {
    let id = ProjectId::explicit("concurrency").expect("id");
    home.project_dir(Area::Cache, &id).expect("project dir")
}

/// A file a reader can check: `FGT1`, the body length and an FNV-1a sum, then the body.
fn payload(writer: u32, round: u32) -> Vec<u8> {
    let len = 16_384 + (writer * 977 + round * 131) % 49_152;
    let mut x = u64::from(writer) << 32 | u64::from(round) | 1;
    let body: Vec<u8> = (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()[0]
        })
        .collect();
    let mut out = b"FGT1".to_vec();
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&fnv(&body).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Whether `bytes` is one whole payload.
fn whole(bytes: &[u8]) -> bool {
    if bytes.len() < 16 || &bytes[..4] != b"FGT1" {
        return false;
    }
    let len = u32::from_le_bytes(bytes[4..8].try_into().unwrap_or_default());
    let sum = u64::from_le_bytes(bytes[8..16].try_into().unwrap_or_default());
    usize::try_from(len).is_ok_and(|l| bytes.len() == 16 + l) && fnv(&bytes[16..]) == sum
}

fn writer(root: &Path, n: u32) {
    let home = home_at(root);
    let dir = project_dir(&home);
    let mut store = Store::open(&home).expect("the store opens");
    for round in 0..ROUNDS {
        let bytes = payload(n, round);
        let _ = atomic::write(&dir.join(format!("writer-{n}.bin")), &bytes).expect("own file");
        let _ = atomic::write(&dir.join("shared.bin"), &bytes).expect("shared file");
        store
            .batch(|tx| {
                for row in 0..ROWS {
                    tx.execute(
                        "INSERT INTO meta (key, value) VALUES (?1, ?2)",
                        [format!("w{n}-{round}-{row}"), "x".repeat(64)],
                    )?;
                }
                Ok(())
            })
            .expect("a batch");
    }
}

/// Writes one whole file, then holds a store transaction open and stops in the middle of replacing
/// the file, and says so on stdout. The parent kills it there.
fn victim(root: &Path) {
    let home = home_at(root);
    let path = project_dir(&home).join("victim.bin");
    let _ = atomic::write(&path, &payload(99, 0)).expect("first version");
    let mut store = Store::open(&home).expect("the store opens");
    let _never = store.batch(|tx| {
        for row in 0..VICTIM_ROWS {
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, 'never')",
                [format!("victim-{row}")],
            )?;
        }
        let _ = atomic::write_with(&path, |f| {
            let next = payload(99, 1);
            f.write_all(&next[..next.len() / 2])?;
            f.sync_all()?;
            println!("{MID_WRITE}");
            std::io::stdout().flush()?;
            std::thread::sleep(Duration::from_secs(120));
            f.write_all(&next[next.len() / 2..])
        });
        Ok(())
    });
}

/// The entry point of every child process; skipped in a normal run.
#[test]
#[ignore = "run only as a child of fifteen_writers_and_one_killed_mid_write"]
fn child_process() {
    let root = PathBuf::from(std::env::var_os(ROOT).expect("FG_TEST_HOME"));
    match std::env::var(ROLE).as_deref() {
        Ok("writer") => writer(
            &root,
            std::env::var(ID).expect("id").parse().expect("number"),
        ),
        Ok("victim") => victim(&root),
        other => panic!("unknown role {other:?}"),
    }
}

fn spawn(root: &Path, role: &str, id: u32) -> std::process::Child {
    Command::new(std::env::current_exe().expect("this test binary"))
        .args([
            "--exact",
            "child_process",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(ROLE, role)
        .env(ID, id.to_string())
        .env(ROOT, root)
        .stdout(if role == "victim" {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn a child")
}

#[derive(Default)]
struct Seen {
    file_reads: u64,
    store_reads: u64,
    faults: Vec<String>,
}

/// Reads every finished file and the store until `stop`, recording anything that is not whole.
fn read_all(root: &Path, stop: &AtomicBool, seen: &Mutex<Seen>) {
    let dir = root.join("cache").join(
        ProjectId::explicit("concurrency")
            .expect("id")
            .folder_name(),
    );
    let store_path = root.join(Area::Store.name());
    let mut last_count = 0;
    while !stop.load(Ordering::Relaxed) {
        let mut faults = Vec::new();
        let mut files = 0;
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(atomic::TEMP_PREFIX) || name == ".project-id" {
                continue;
            }
            match std::fs::read(entry.path()) {
                Ok(bytes) if whole(&bytes) => files += 1,
                Ok(bytes) => faults.push(format!("{name}: {} bytes, not whole", bytes.len())),
                Err(e) => faults.push(format!("{name}: {e}")),
            }
        }
        let mut stores = 0;
        if let Ok(store) = Reader::open(&store_path, MIGRATIONS) {
            let conn = store.connection();
            if store.schema().map_or(0, |s| s.written) >= 1 {
                match conn.query_row(
                    "SELECT count(*) FROM meta WHERE key <> 'oldest_usable_schema'",
                    [],
                    |r| r.get::<_, u32>(0),
                ) {
                    Ok(n) if n % ROWS != 0 => faults.push(format!("{n} rows: half a batch")),
                    Ok(n) if n < last_count => faults.push(format!("{n} rows after {last_count}")),
                    Ok(n) => {
                        last_count = n;
                        stores += 1;
                    }
                    Err(e) => faults.push(format!("count failed: {e}")),
                }
                match conn.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0)) {
                    Ok(ok) if ok == "ok" => {}
                    other => faults.push(format!("quick_check: {other:?}")),
                }
            }
        }
        let mut s = seen.lock().expect("lock");
        s.file_reads += files;
        s.store_reads += stores;
        s.faults.extend(faults);
    }
}

fn wait_for_mid_write(child: &mut std::process::Child) {
    let out = child.stdout.take().expect("victim stdout");
    // The test harness prints its own words first, on the same line too.
    let reached = BufReader::new(out)
        .lines()
        .map_while(Result::ok)
        .any(|line| line.contains(MID_WRITE));
    assert!(reached, "the victim did not reach the middle of its write");
}

#[test]
fn fifteen_writers_and_one_killed_mid_write() {
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path().join("home");
    let started = Instant::now();

    let stop = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Seen::default()));
    let reader = {
        let (root, stop, seen) = (root.clone(), Arc::clone(&stop), Arc::clone(&seen));
        std::thread::spawn(move || read_all(&root, &stop, &seen))
    };

    let mut writers: Vec<_> = (0..WRITERS).map(|n| spawn(&root, "writer", n)).collect();
    let mut victim = spawn(&root, "victim", 0);
    wait_for_mid_write(&mut victim);
    victim.kill().expect("kill the victim");
    let status = victim.wait().expect("reap the victim");
    assert!(
        !status.success(),
        "the victim finished instead of being killed"
    );

    for w in writers.iter_mut() {
        let out = w.wait().expect("a writer ends");
        assert!(out.success(), "a writer failed");
    }
    let wrote = started.elapsed();
    stop.store(true, Ordering::Relaxed);
    reader.join().expect("the reader ends");

    let seen = seen.lock().expect("lock");
    assert!(seen.faults.is_empty(), "a reader saw: {:#?}", seen.faults);
    assert!(
        seen.file_reads > 0 && seen.store_reads > 0,
        "the reader read nothing"
    );

    let home = home_at(&root);
    let files = project_dir(&home);
    for n in 0..WRITERS {
        let bytes = std::fs::read(files.join(format!("writer-{n}.bin"))).expect("own file");
        assert_eq!(bytes, payload(n, ROUNDS - 1), "writer {n}'s last version");
    }
    assert!(whole(
        &std::fs::read(files.join("shared.bin")).expect("shared")
    ));
    assert_eq!(
        std::fs::read(files.join("victim.bin")).expect("victim file"),
        payload(99, 0),
        "the killed write must leave the first version whole"
    );

    let store =
        Reader::open(&home.path(Area::Store), MIGRATIONS).expect("the store reads after the kill");
    let conn = store.connection();
    let ok: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("integrity check");
    assert_eq!(ok, "ok");
    let rows: u32 = conn
        .query_row(
            "SELECT count(*) FROM meta WHERE key <> 'oldest_usable_schema'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(rows, WRITERS * ROUNDS * ROWS);
    let victim_rows: u32 = conn
        .query_row(
            "SELECT count(*) FROM meta WHERE key LIKE 'victim-%'",
            [],
            |r| r.get(0),
        )
        .expect("count");
    assert_eq!(victim_rows, 0, "the killed transaction must leave no rows");
    eprintln!(
        "{WRITERS} writers, {} file writes, {} rows in {wrote:?}; reader: {} file reads, {} store reads",
        WRITERS * ROUNDS * 2,
        rows,
        seen.file_reads,
        seen.store_reads
    );
}
