use super::{database, home};
use crate::common::{self, connect};
use fastgate_db::gc::Stop;
use fastgate_db::{Capacity, SessionOptions, handout, server};
use std::path::Path;
use std::time::Duration;

#[test]
fn lost_shards_recover_after_borrowers_retire() {
    super::in_live_fixture(
        "live_concurrent::lost_shards::lost_shards_recover_after_borrowers_retire",
        |root| {
            a_lost_shard_waits_for_borrowers_then_recovers(root, true);
            a_lost_shard_waits_for_borrowers_then_recovers(root, false);
        },
    );
}

fn a_lost_shard_waits_for_borrowers_then_recovers(root: &Path, collect_first: bool) {
    let dir = home().db_dir();
    let db = database(root, &home().marks());
    let options = SessionOptions {
        capacity: Some(Capacity {
            test_threads: 2,
            connections_per_case: 4,
        }),
        createdb_cases: vec!["raw".into()],
        ..SessionOptions::default()
    };
    let session = common::open_with(&dir, &db, &options).unwrap();
    let run = session.file.clone();
    let active_file = session.opened.run_file.clone();
    let first = handout::copy(&active_file, Some("ordinary")).unwrap();
    let second = handout::copy(&active_file, Some("raw")).unwrap();
    let folder = dir.join(&session.opened.identity);
    let record = server::read_record(&folder).unwrap().unwrap();
    let lost = &record.shards[second.shard];
    assert!(
        std::process::Command::new("docker")
            .args(["rm", "--force", &lost.container_id])
            .output()
            .unwrap()
            .status
            .success()
    );

    let stop = Stop::IdleFor(Duration::from_secs(86_400));
    let report = common::collect(&dir, stop).unwrap();
    assert!(
        report
            .kept
            .iter()
            .any(|note| note.contains("a shard is missing"))
    );
    assert!(report.dropped_copies.is_empty());
    assert!(connect(&first.urls[0]).query("SELECT 1").is_ok());
    assert!(common::open_with(&dir, &db, &options).is_err());
    drop(session);
    if collect_first {
        let report = common::collect(&dir, stop).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(report.forgotten_runs.contains(&run.run));
    }

    let recovered =
        common::open_with(&dir, &db, &options).expect("the retired shards were repaired");
    assert!(!active_file.exists());
    assert!(fastgate_db::lease::list(&run.cases_dir).unwrap().is_empty());
    let fresh = server::read_record(&folder).unwrap().unwrap();
    assert_eq!(fresh.shards.len(), 2);
    assert_ne!(
        fresh.shards[first.shard].container_id,
        record.shards[first.shard].container_id
    );
    assert!(handout::copy(&recovered.opened.run_file, Some("raw")).is_ok());
    assert!(recovered.close().failures.is_empty());
}
