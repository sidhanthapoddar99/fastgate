//! Two processes open one old store as a newer build at the same moment. The step must run once:
//! both succeed, the store ends at the new schema, and the step's one row is there once.

use super::DEADLINE;
use super::children::UPGRADE;
use super::procs::{Guard, spawn};
use fastgate_analytics::{Reader, Store};
use std::time::Instant;

#[test]
fn two_processes_upgrade_one_old_store_at_once() {
    for _ in 0..10 {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        drop(Store::open_at(&path, &UPGRADE[..1]).expect("an old store"));
        let deadline = Instant::now() + DEADLINE;
        let mut guard = Guard((0..2).map(|n| spawn(&path, "upgrader", n)).collect());
        guard.release(dir.path(), deadline);
        for n in 0..2 {
            assert!(guard.get(n).wait(deadline).success(), "upgrader {n} failed");
        }
        let r = Reader::open(&path, UPGRADE).expect("reader");
        assert_eq!(r.schema().expect("schema").written, 2);
        let rows: u32 = r
            .connection()
            .query_row("SELECT count(*) FROM upgraded", [], |row| row.get(0))
            .expect("count");
        assert_eq!(rows, 1, "the step ran more than once");
    }
}
