//! One run of the main test: the children, the reader thread and the steps between them.

use super::procs::{Guard, Proc, random, spawn};
use super::reader::{Seen, read_all};
use super::{DEADLINE, KILLED, VICTIM, WRITERS};
use fastgate_analytics::{Reader, store::MIGRATIONS};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) struct Run {
    /// Dropped first, so the children die before their folder is deleted.
    pub guard: Guard,
    pub root: PathBuf,
    pub deadline: Instant,
    pub seed: u64,
    stop: Arc<AtomicBool>,
    pub seen: Arc<Mutex<Seen>>,
    reader_done: Receiver<()>,
    _dir: tempfile::TempDir,
}

impl Run {
    /// Spawns the writers and the victim, starts the reader on the home that does not exist yet,
    /// and lets every child go at once.
    pub(crate) fn start() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("home");
        let deadline = Instant::now() + DEADLINE;
        let mut guard = Guard::default();
        for n in 0..WRITERS {
            guard.0.push(spawn(&root, "writer", n));
        }
        guard.0.push(spawn(&root, "victim", VICTIM));
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (done, reader_done) = channel();
        {
            let (root, stop, seen) = (root.clone(), stop.clone(), seen.clone());
            std::thread::spawn(move || {
                read_all(&root, &stop, &seen);
                let _ = done.send(());
            });
        }
        guard.release(dir.path(), deadline);
        let seed = u64::from(std::process::id()) | 1;
        eprintln!("seed {seed}");
        Self {
            _dir: dir,
            root,
            guard,
            deadline,
            seed,
            stop,
            seen,
            reader_done,
        }
    }

    /// Waits for the victim's pause, then for one full reader pass that started after it. Returns
    /// the WAL growth the victim reported.
    pub(crate) fn victim_paused(&mut self) -> u64 {
        let deadline = self.deadline;
        let grown = self.guard.get(VICTIM).wait_line("mid-write", deadline);
        let start = self.seen.lock().expect("lock").passes;
        while self.seen.lock().expect("lock").passes < start + 2 {
            assert!(
                Instant::now() < deadline,
                "the reader made no pass while the victim paused"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        grown.parse().expect("a size")
    }

    /// Kills `p` and checks the store. The kill must end a live process.
    pub(crate) fn kill(&mut self, id: u32) {
        let deadline = self.deadline;
        assert!(
            self.guard.get(id).kill(deadline),
            "child {id} was not alive when killed"
        );
        assert_eq!(integrity(&self.root), "ok", "after killing child {id}");
    }

    /// Kills each writer in [`KILLED`] once it finishes a random round one to four past where it is
    /// when this starts, so it dies in the middle of its loop, which runs far longer than that. All
    /// three are watched at once.
    pub(crate) fn kill_writers_mid_loop(&mut self) {
        let mut reached: BTreeMap<u32, u64> = KILLED.iter().map(|&n| (n, 0)).collect();
        self.note_rounds(&mut reached);
        let mut targets: Vec<(u32, u64)> = KILLED
            .iter()
            .map(|&n| (n, reached[&n] + 1 + random(&mut self.seed, 4)))
            .collect();
        while !targets.is_empty() {
            assert!(
                Instant::now() < self.deadline,
                "the writers stopped reporting rounds"
            );
            self.note_rounds(&mut reached);
            let due: Vec<u32> = targets
                .iter()
                .filter(|&&(n, round)| reached[&n] >= round)
                .map(|&(n, _)| n)
                .collect();
            for n in due {
                self.kill(n);
                targets.retain(|&(m, _)| m != n);
            }
            std::thread::sleep(Duration::from_micros(200));
        }
    }

    /// Records the highest round each writer in `reached` has reported so far.
    fn note_rounds(&mut self, reached: &mut BTreeMap<u32, u64>) {
        for (&n, best) in reached.iter_mut() {
            if let Some(round) = highest_round(self.guard.get(n)) {
                *best = (*best).max(round);
            }
        }
    }

    /// Waits for every writer that was not killed to finish its loop, then stops the reader.
    pub(crate) fn finish(&mut self) -> Duration {
        let deadline = self.deadline;
        for n in (0..WRITERS).filter(|n| !KILLED.contains(n)) {
            assert!(
                self.guard.get(n).wait(deadline).success(),
                "writer {n} failed"
            );
        }
        let took = DEADLINE - deadline.saturating_duration_since(Instant::now());
        self.stop.store(true, Ordering::Relaxed);
        self.reader_done
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the reader stops in time");
        took
    }
}

/// SQLite's full integrity check of the home's store.
pub(crate) fn integrity(root: &Path) -> String {
    let path = fastgate_store::Area::Store.path(root);
    let r = Reader::open(&path, MIGRATIONS).expect("the store reads");
    r.connection()
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("check")
}

/// The highest round in the lines a writer printed since the last look.
fn highest_round(p: &mut Proc) -> Option<u64> {
    p.drain()
        .iter()
        .filter_map(|line| line.strip_prefix("round ")?.parse().ok())
        .max()
}
