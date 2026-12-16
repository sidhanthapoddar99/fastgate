//! How long the read takes on a store as full as a busy machine keeps it. Run it on purpose, in a
//! release build: `cargo test --release -p fastgate-analytics activity_speed -- --ignored
//! --nocapture`.

use super::{DAY, NOW, midnight, reader, store};
use crate::commands::read::activity::activity;
use rusqlite::params;
use std::time::Instant;

const COMMANDS: i64 = 50_000;
const STARTERS: [(&str, Option<&str>); 4] = [
    ("agent", Some("Claude Code")),
    ("agent", Some("Codex")),
    ("person", None),
    ("script", None),
];

/// Writes `COMMANDS` commands over 92 days, three targets each, with a reused pass every fifth.
fn fill(dir: &std::path::Path) {
    let mut store = store(dir);
    let first = midnight() - 91 * DAY;
    let step = (NOW - first) / COMMANDS;
    store
        .batch(|tx| {
            let mut run = tx.prepare(
                "INSERT INTO command_run (id, project, started_ms, command, worktree, commit_id,
                   fastgate, exit, whole_ns, waited_ns, ready_ns, built_ns, tested_ns, finished_ns,
                   args, wait_kind, grant_bytes, started_by, agent, agent_session)
                 VALUES (?1, ?2, ?3, 'run', '/w', ?4, '0', ?5, 9000000000, ?6, 0, 3000000000,
                   4000000000, 0, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?;
            let mut target = tx.prepare(
                "INSERT INTO command_target (command_id, kind, target, status, wall_ns, cpu_ns,
                   peak_bytes, passed, failed, skipped, not_run)
                 VALUES (?1, 'test', ?2, 'passed', 3000000000, ?3, ?4, ?5, 0, 1, 0)",
            )?;
            let mut reused = tx.prepare(
                "INSERT INTO command_reused (command_id, target, origin, saved_ns)
                 VALUES (?1, 't9', 'o', ?2)",
            )?;
            for n in 0..COMMANDS {
                let id = format!("c{n}");
                let (kind, agent) = STARTERS[usize::try_from(n % 4).expect("small")];
                let session = agent.map(|_| format!("s{}", n / 40));
                let exit = [0, 0, 0, 1, 0, 2, 0, 130][usize::try_from(n % 8).expect("small")];
                let waited = (n % 11 != 0).then_some(2_000_000_000_i64);
                let args = ["[]", "[\"--all\"]", "[\"--no-cache\"]"]
                    [usize::try_from(n % 3).expect("small")];
                run.execute(params![
                    id,
                    format!("p{}", n % 6),
                    first + n * step,
                    format!("commit{}", n / 7),
                    exit,
                    waited,
                    (n % 13 != 0).then_some(args),
                    (n % 9 == 0).then_some("memory"),
                    (n % 17 != 0).then_some(1_i64 << 30),
                    kind,
                    agent,
                    session,
                ])?;
                for t in 0..3 {
                    let known = (n + t) % 19 != 0;
                    let cpu = known.then_some(2_500_000_000_i64);
                    let cases = known.then_some(12);
                    target.execute(params![
                        id,
                        format!("t{t}"),
                        cpu,
                        known.then_some(1_i64 << 28),
                        cases
                    ])?;
                }
                if n % 5 == 0 {
                    reused.execute(params![id, (n % 10 == 0).then_some(1_000_000_000_i64)])?;
                }
            }
            Ok(())
        })
        .expect("filled");
}

#[test]
#[ignore = "a measure, run on purpose in a release build"]
fn activity_speed() {
    let dir = tempfile::tempdir().expect("temp");
    fill(dir.path());
    let reader = reader(dir.path());
    let mut times = Vec::new();
    let mut read = None;
    for _ in 0..7 {
        let began = Instant::now();
        read = activity(&reader, NOW).expect("read");
        times.push(began.elapsed());
    }
    times.sort();
    let read = read.expect("a store with commands");
    let runs: u64 = read.days.iter().map(|b| b.sums.runs).sum();
    eprintln!(
        "{COMMANDS} commands: fastest {:?}, median {:?}, slowest {:?}; {} hour and {} day buckets, {} starter rows",
        times[0],
        times[times.len() / 2],
        times[times.len() - 1],
        read.hours.len(),
        read.days.len(),
        read.starters.len()
    );
    assert_eq!(runs, u64::try_from(COMMANDS).expect("small"));
    parts(&reader);
}

/// The time of each part of one read.
fn parts(reader: &crate::Reader) {
    use crate::commands::read::activity::{Columns, buckets, clock::Clock, starters};
    let conn = reader.connection();
    let began = Instant::now();
    let clock = Clock::read(conn, NOW).expect("clock");
    let at_clock = began.elapsed();
    let columns = Columns::of(reader.schema().written);
    buckets::read(conn, &clock, &columns, 2_000).expect("buckets");
    let at_buckets = began.elapsed();
    starters::read(conn, &clock, &columns).expect("starters");
    eprintln!(
        "clock {at_clock:?}, buckets {:?}, starters {:?}",
        at_buckets - at_clock,
        began.elapsed() - at_buckets
    );
}
