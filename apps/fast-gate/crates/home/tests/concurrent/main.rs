//! Many processes share one home. Fifteen writers start behind a barrier and open a fresh home at
//! once, across three projects, each replacing its own file and one contended file and writing a
//! batch of rows per round. Three of them are killed at random times, with an integrity check
//! after each kill. One more process spills an uncommitted transaction into the WAL and is killed in
//! the middle of replacing a file. A reader checks every file and the store the whole time. No read
//! may see half a file, a file vanish, half a batch, the killed transaction or a broken store.
//!
//! The processes are this test binary run again with `child_process` selected, so no extra binary
//! is needed. Every wait has a deadline, and a guard kills and reaps the children on any failure.

mod children;
mod payload;
mod reader;

use children::{MID_WRITE, home_at, project_dir};
use fast_gate_home::{Area, Reader, store::MIGRATIONS};
use payload::{payload, whole};
use reader::{Seen, read_all};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const WRITERS: u32 = 15;
const ROUNDS: u32 = 20;
const ROWS: u32 = 25;
/// Writers killed at random times.
const KILLED: [u32; 3] = [2, 7, 11];
/// Rows of 2 KiB the victim never commits: about 4 MiB, far more than its 8-page cache.
const VICTIM_ROWS: u32 = 2000;
/// The least WAL the victim must have spilled before it is killed.
const SPILLED: u64 = 1 << 20;
const PROJECTS: [&str; 3] = ["alpha", "beta", "gamma"];
const SHARED_PROJECT: &str = "alpha";
const GO: &str = "go";
const ROLE: &str = "FG_TEST_ROLE";
const ID: &str = "FG_TEST_ID";
const ROOT: &str = "FG_TEST_HOME";
const DEADLINE: Duration = Duration::from_secs(120);

/// The entry point of every child process; skipped in a normal run.
#[test]
#[ignore = "run only as a child of fifteen_writers_three_killed_and_one_killed_mid_write"]
fn child_process() {
    let root = PathBuf::from(std::env::var_os(ROOT).expect("FG_TEST_HOME"));
    match std::env::var(ROLE).as_deref() {
        Ok("writer") => children::writer(&root, std::env::var(ID).expect("id").parse().expect("n")),
        Ok("victim") => children::victim(&root),
        other => panic!("unknown role {other:?}"),
    }
}

/// The children; dropping it kills and reaps every one still running.
struct Guard(Vec<(u32, Child)>);

impl Drop for Guard {
    fn drop(&mut self) {
        for (_, child) in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Guard {
    fn child(&mut self, n: u32) -> &mut Child {
        &mut self.0.iter_mut().find(|(m, _)| *m == n).expect("child").1
    }

    /// Waits for child `n` until the deadline; returns whether it exited successfully.
    fn wait(&mut self, n: u32, deadline: Instant) -> bool {
        let child = self.child(n);
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                return status.success();
            }
            assert!(
                Instant::now() < deadline,
                "child {n} did not finish in time"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn spawn(root: &Path, role: &str, id: u32) -> Child {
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

/// The victim's `mid-write <wal bytes>` line, read on a thread so the wait has a deadline.
fn wait_mid_write(victim: &mut Child) -> u64 {
    let out = victim.stdout.take().expect("victim stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(rest) = line.split(MID_WRITE).nth(1) {
                let _ = tx.send(rest.trim().parse::<u64>().unwrap_or(0));
                return;
            }
        }
    });
    rx.recv_timeout(DEADLINE)
        .expect("the victim reached its mid-write point")
}

/// A pseudo-random delay up to 150 ms from `seed`, so a failing run can be repeated.
fn delay(seed: &mut u64) -> Duration {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    Duration::from_millis(*seed % 150)
}

fn integrity(root: &Path) -> String {
    let r = Reader::open(&root.join(Area::Store.name()), MIGRATIONS).expect("the store reads");
    r.connection()
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("check")
}

#[test]
fn fifteen_writers_three_killed_and_one_killed_mid_write() {
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path().join("home");
    let mut seed = u64::from(std::process::id()) | 1;
    eprintln!("seed {seed}");
    let mut guard = Guard(Vec::new());
    for n in 0..WRITERS {
        guard.0.push((n, spawn(&root, "writer", n)));
    }
    guard.0.push((99, spawn(&root, "victim", 99)));
    let started = Instant::now();
    std::fs::write(dir.path().join(GO), "").expect("go");
    let deadline = started + DEADLINE;

    let spilled = wait_mid_write(guard.child(99));
    let home = home_at(&root);
    let stop = Arc::new(AtomicBool::new(false));
    let seen = Arc::new(Mutex::new(Seen::default()));
    let reader = {
        let (home, stop, seen) = (home.clone(), stop.clone(), seen.clone());
        std::thread::spawn(move || read_all(&home, &stop, &seen))
    };
    guard.child(99).kill().expect("kill the victim");
    assert_eq!(integrity(&root), "ok", "after the victim's kill");
    for n in KILLED {
        std::thread::sleep(delay(&mut seed));
        let _ = guard.child(n).kill();
        let _ = guard.child(n).wait();
        assert_eq!(integrity(&root), "ok", "after killing writer {n}");
    }
    for n in (0..WRITERS).filter(|n| !KILLED.contains(n)) {
        assert!(guard.wait(n, deadline), "writer {n} failed");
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
    assert!(
        spilled >= SPILLED,
        "the victim's WAL held only {spilled} bytes"
    );
    check_final(&root, &home);
    eprintln!(
        "{WRITERS} writers, {} killed, {wrote:?}; victim WAL {spilled} bytes; {} file reads, {} store reads",
        KILLED.len(),
        seen.file_reads,
        seen.store_reads
    );
}

fn check_final(root: &Path, home: &fast_gate_home::Home) {
    assert_eq!(integrity(root), "ok");
    let r = Reader::open(&home.path(Area::Store), MIGRATIONS).expect("reader");
    let count = |who: &str| -> u32 {
        r.connection()
            .query_row("SELECT count(*) FROM meta WHERE value = ?1", [who], |row| {
                row.get(0)
            })
            .expect("count")
    };
    for n in 0..WRITERS {
        let rows = count(&format!("w{n}"));
        if KILLED.contains(&n) {
            assert_eq!(rows % ROWS, 0, "killed writer {n} left half a batch");
        } else {
            assert_eq!(rows, ROUNDS * ROWS, "writer {n}");
            let own = project_dir(home, PROJECTS[n as usize % PROJECTS.len()]);
            let bytes = std::fs::read(own.join(format!("writer-{n}.bin"))).expect("own file");
            assert_eq!(bytes, payload(n, ROUNDS - 1), "writer {n}'s last file");
        }
    }
    let victim_rows: u32 = r
        .connection()
        .query_row(
            "SELECT count(*) FROM meta WHERE key LIKE 'victim-%'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(victim_rows, 0, "the killed transaction left rows");
    let shared = project_dir(home, SHARED_PROJECT);
    assert_eq!(
        std::fs::read(shared.join("victim.bin")).expect("victim"),
        payload(99, 0)
    );
    assert!(whole(
        &std::fs::read(shared.join("contended.bin")).expect("contended")
    ));
}
