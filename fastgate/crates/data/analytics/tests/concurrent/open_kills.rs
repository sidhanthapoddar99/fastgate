//! Kills inside the slow parts of starting up and of writing: `Home::open`, the switch to WAL, the
//! first migration, and the commit of a large transaction. After each kill the home must open, the
//! store must pass SQLite's integrity check, and a transaction must be all there or not at all.

use super::DEADLINE;
use super::children::COMMIT_ROWS;
use super::procs::{Guard, random, spawn};
use super::run::integrity;
use fastgate_analytics::{Store, store::MIGRATIONS};
use fastgate_store::Home;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const OPEN_ROUNDS: u32 = 16;
const OPENERS: u32 = 4;
/// Openers killed each round; the others must finish.
const OPEN_KILLS: u32 = 2;
const COMMIT_ROUNDS: u32 = 20;

#[test]
fn kills_inside_open_the_wal_switch_and_the_migration_leave_a_usable_home() {
    let mut seed = u64::from(std::process::id()) | 1;
    let mut phases: BTreeMap<&str, u32> = BTreeMap::new();
    for _ in 0..OPEN_ROUNDS {
        open_round(&mut seed, &mut phases);
    }
    eprintln!("seed {seed}; killed openers by the last step they reported: {phases:?}");
    let early = phases.get("before home").unwrap_or(&0) + phases.get("in store open").unwrap_or(&0);
    assert!(
        early > 0,
        "no kill landed before the store was open: {phases:?}"
    );
}

/// One fresh home that several openers start at once; two are killed a random moment after `go`.
fn open_round(seed: &mut u64, phases: &mut BTreeMap<&'static str, u32>) {
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path().join("home");
    let deadline = Instant::now() + DEADLINE;
    let mut guard = Guard((0..OPENERS).map(|n| spawn(&root, "opener", n)).collect());
    guard.release(dir.path(), deadline);
    std::thread::sleep(Duration::from_micros(random(seed, 4000)));
    for n in 0..OPEN_KILLS {
        let p = guard.get(n);
        let live = p.kill(deadline);
        p.drain();
        let phase = match (live, p.last.as_deref()) {
            (false, _) => "finished first",
            (true, Some("home")) => "in store open",
            (true, Some("store" | "done")) => "after store open",
            (true, _) => "before home",
        };
        *phases.entry(phase).or_default() += 1;
    }
    for n in OPEN_KILLS..OPENERS {
        assert!(
            guard.get(n).wait(deadline).success(),
            "opener {n} failed after a kill"
        );
    }
    let home = Home::fixture(&root);
    let store = Store::open(&home).expect("the store opens after the kills");
    let last = MIGRATIONS.last().map_or(0, |m| m.version);
    assert_eq!(store.schema().expect("schema").written, last);
    drop(store);
    assert_eq!(integrity(&root), "ok");
}

#[test]
fn a_kill_inside_a_large_commit_leaves_all_of_it_or_none() {
    let mut seed = u64::from(std::process::id()) | 1;
    let mut outcomes: BTreeMap<&str, u32> = BTreeMap::new();
    for _ in 0..COMMIT_ROUNDS {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("home");
        let deadline = Instant::now() + DEADLINE;
        let mut guard = Guard(vec![spawn(&root, "committer", 0)]);
        guard.get(0).wait_line("commit", deadline);
        std::thread::sleep(Duration::from_micros(random(&mut seed, 10_000)));
        let live = guard.get(0).kill(deadline);
        assert_eq!(integrity(&root), "ok");
        let rows = committed_rows(&root);
        assert!(
            rows == 0 || rows == COMMIT_ROWS,
            "{rows} of {COMMIT_ROWS} rows committed"
        );
        let outcome = match (live, rows) {
            (true, 0) => "killed, none",
            (true, _) => "killed, all",
            (false, _) => "finished first",
        };
        *outcomes.entry(outcome).or_default() += 1;
    }
    eprintln!("seed {seed}; large commits: {outcomes:?}");
}

fn committed_rows(root: &std::path::Path) -> u32 {
    let path = fastgate_store::Area::Store.path(root);
    let r = fastgate_analytics::Reader::open(&path, MIGRATIONS).expect("reader");
    r.connection()
        .query_row("SELECT count(*) FROM meta WHERE key LIKE 'c%'", [], |row| {
            row.get(0)
        })
        .expect("count")
}
