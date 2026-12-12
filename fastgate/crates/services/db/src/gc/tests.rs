//! `shard_gc` signs in to a shard's management database once when no run needs the queue, and
//! lets that connection go before it asks the queue about a run.

use super::*;
use crate::wire::Row;
use crate::wire::fake_server::FakeServer;

const PASSWORD: &str = "fake-password";

/// A shard that records `runs` and holds no copies and no roles.
fn shard_with(runs: Vec<Row>) -> FakeServer {
    FakeServer::start(PASSWORD, move |sql| {
        if sql.contains("FROM fastgate_format") {
            vec![vec![Some(records::FORMAT.to_string())]]
        } else if sql.contains("FROM fastgate_runs") {
            runs.clone()
        } else {
            Vec::new()
        }
    })
}

fn collect_shard(server: &FakeServer, dir: &Path) -> Report {
    let shard = server::Shard {
        container: "fake".into(),
        container_id: "fake-id".into(),
        port: server.port,
    };
    let mut report = Report::default();
    shard_gc(dir, &shard, PASSWORD, None, &mut report).expect("collected");
    report
}

fn run_row(run: &str) -> Row {
    [run, "db", "/project", run, "1", "2026-12-09T00:00:00Z"]
        .into_iter()
        .map(|v| Some(v.to_owned()))
        .collect()
}

#[test]
fn a_shard_with_no_live_run_is_read_on_one_connection() {
    let dir = tempfile::tempdir().expect("temp");
    let server = shard_with(Vec::new());
    let report = collect_shard(&server, dir.path());
    assert_eq!(server.accepted(), 1);
    assert!(report.kept.is_empty(), "{:?}", report.kept);
}

#[test]
fn a_closing_run_does_not_need_a_second_connection() {
    let dir = tempfile::tempdir().expect("temp");
    std::fs::create_dir_all(dir.path().join("runs")).expect("runs");
    std::fs::write(
        dir.path()
            .join("runs")
            .join(format!("closing-run.{CLOSING_EXTENSION}")),
        "",
    )
    .expect("closing marker");
    let server = shard_with(vec![run_row("closing-run")]);
    let report = collect_shard(&server, dir.path());
    assert_eq!(server.accepted(), 1);
    assert!(report.kept.is_empty(), "{:?}", report.kept);
}

#[test]
fn a_run_checked_with_the_queue_is_read_around_on_a_new_connection() {
    let dir = tempfile::tempdir().expect("temp");
    let server = shard_with(vec![run_row("live-run")]);
    let report = collect_shard(&server, dir.path());
    assert_eq!(server.accepted(), 2);
    assert_eq!(
        report.kept,
        ["run live-run: the queue could not verify its tree exited"]
    );
}
