use super::*;
use crate::commands::{
    Busy, Cases, Command, Ended, Parts, Phases, Reused, TargetCost, record_ended,
};
use crate::commands::{Held, Waits};
use crate::store::MIGRATIONS;
use crate::{Reader, Store};
use fastgate_base::starter::Starter;
use std::path::Path;
use std::time::Duration;

mod equivalence;
mod speed;
mod summaries;

/// 12 December 2026, 12:00 UTC. Every test places its commands from the local start of this day,
/// so it holds in any time zone.
const NOW: i64 = 1_797_076_800_000;
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

fn store(dir: &Path) -> Store {
    Store::open_at(&dir.join("store.sqlite"), MIGRATIONS).expect("open")
}

fn reader(dir: &Path) -> Reader {
    Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader")
}

fn read(dir: &Path, most: usize) -> Activity {
    let reader = reader(dir);
    read_all(
        reader.connection(),
        (reader.schema().written, NOW, 90),
        most,
    )
    .expect("activity")
}

/// One query on SQLite's own local clock, with `?1` the seconds since 1970.
fn local<T: rusqlite::types::FromSql>(sql: &str, ms: i64) -> T {
    let conn = rusqlite::Connection::open_in_memory().expect("memory");
    conn.query_row(sql, [ms.div_euclid(1000)], |row| row.get(0))
        .expect(sql)
}

/// When today began on the local clock.
fn midnight() -> i64 {
    local(
        "SELECT 1000 * unixepoch(?1, 'unixepoch', 'localtime', 'start of day', 'utc')",
        NOW,
    )
}

fn hour_of(ms: i64) -> u8 {
    local(
        "SELECT CAST(strftime('%H', ?1, 'unixepoch', 'localtime') AS INTEGER)",
        ms,
    )
}

fn day_of(ms: i64) -> String {
    local("SELECT date(?1, 'unixepoch', 'localtime')", ms)
}

fn agent(session: &str) -> Starter {
    Starter::Agent {
        name: "Claude Code".into(),
        session: Some(session.into()),
    }
}

fn command(id: &str, started_ms: i64) -> Command {
    Command {
        id: id.into(),
        short_id: None,
        project: "p".into(),
        started_ms,
        saved_ms: None,
        uncommitted: None,
        command: "run".into(),
        args: Some(Vec::new()),
        started_by: agent("s1"),
        worktree: "/w".into(),
        commit: Some("abc".into()),
        filter: None,
        fastgate: "0".into(),
        report: None,
        exit: 0,
        whole: Duration::from_secs(4),
        parts: Ok(Parts {
            tested: Duration::from_secs(4),
            ..Parts::default()
        }),
        wait_reason: None,
        wait_kind: None,
        edited: None,
        grant_bytes: None,
        grant_threads: None,
        widths: None,
        targets: Vec::new(),
        reused: Vec::new(),
        units: Vec::new(),
        failures: Vec::new(),
        graph: None,
    }
}

/// A target that started and said everything about itself.
fn measured(target: &str) -> TargetCost {
    TargetCost {
        kind: "test".into(),
        target: target.into(),
        status: "passed".into(),
        span: None,
        wall: Duration::from_secs(3),
        cases: Some(Cases {
            passed: 5,
            failed: 1,
            skipped: 2,
            not_run: 0,
            overlap: Some(0),
        }),
        writes: Ok((10, "cgroup".into())),
        cpu: Ok(Busy {
            cpu: Duration::from_secs(2),
            waiting: None,
        }),
        phases: Ok(Phases::default()),
        placement: None,
        peak_bytes: Some(500),
        waits: Waits::default(),
        held: Held::default(),
        why_ran: None,
        ram_bytes: None,
        ram_skipped: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        average_bytes: Some(300),
        log: None,
    }
}

/// A target that started and said nothing: no processor time, no case counts and no peak.
fn unmeasured(target: &str) -> TargetCost {
    TargetCost {
        status: "failed".into(),
        wall: Duration::from_secs(1),
        cases: None,
        cpu: Err("no cgroup measured it".into()),
        peak_bytes: None,
        waits: Waits::default(),
        held: Held::default(),
        why_ran: None,
        average_bytes: None,
        ..measured(target)
    }
}

fn keep(store: &mut Store, command: &Command) {
    let ended = Ended {
        command: Some(command),
        ..Ended::default()
    };
    record_ended(store, ended).expect("record");
}

fn reused(targets: &[&str]) -> Vec<Reused> {
    let one = |target: &&str| Reused {
        target: (*target).into(),
        origin: "none".into(),
        saved: None,
        saved_bytes: None,
    };
    targets.iter().map(one).collect()
}

/// Five commands of one session in project `p` and one of a person in `q`, ten hours into today.
fn small_store(dir: &Path) -> i64 {
    let mut store = store(dir);
    let at = midnight() + 10 * HOUR;
    let mut c1 = command("c1", at);
    c1.parts = Ok(Parts {
        waited: Duration::from_secs(1),
        built: Duration::from_secs(2),
        tested: Duration::from_secs(1),
        ..Parts::default()
    });
    (c1.args, c1.grant_bytes) = (Some(vec!["--all".into()]), Some(1_000));
    c1.wait_kind = Some("memory".into());
    c1.targets.push(measured("t1"));
    let mut c2 = command("c2", at + MINUTE);
    (c2.exit, c2.parts) = (1, Err("left out".into()));
    c2.args = Some(vec!["--no-cache".into()]);
    c2.targets.push(unmeasured("t2"));
    c2.reused = reused(&["t1", "ghost"]);
    let mut c3 = command("c3", at + 2 * MINUTE);
    (c3.project, c3.started_by, c3.exit, c3.args) = ("q".into(), Starter::Person, 130, None);
    let mut c4 = command("c4", at + 3 * MINUTE);
    (c4.args, c4.grant_bytes) = (Some(vec!["--all".into()]), Some(3_000));
    let mut c5 = command("c5", at + 5 * MINUTE);
    c5.args = Some(vec!["--all".into()]);
    for c in [&c1, &c2, &c3, &c4, &c5] {
        keep(&mut store, c);
    }
    at
}

#[test]
fn an_hour_and_its_day_add_up_their_commands_and_count_what_was_not_measured() {
    let dir = tempfile::tempdir().expect("temp");
    let at = small_store(dir.path());
    let activity = read(dir.path(), MOST_BUCKETS);
    let hour = hour_of(at + 4_000);
    let ours = |b: &&Bucket| b.starter == "Claude Code" && b.project == "p";
    let in_hour = activity.hours.iter().find(ours).expect("the agent's hour");
    assert_eq!((in_hour.age, in_hour.hour), (0, Some(hour)));
    assert_eq!(in_hour.day, day_of(at));
    let secs = Duration::from_secs;
    let want = Sums {
        runs: 4,
        passed: 3,
        failed: 1,
        whole: secs(16),
        waited: secs(1),
        built: secs(2),
        tested: secs(9),
        parts_unknown: 1,
        tests: 8,
        tests_unknown: 1,
        reused: 2,
        saved: secs(3),
        saved_unknown: 1,
        cpu: secs(2),
        cpu_unknown: 1,
        reserved_most: Some(3_000),
        reserved_unknown: 2,
        peak_most: Some(500),
        peak_unknown: 1,
        waited_memory: 1,
        ..Sums::default()
    };
    let s = &in_hour.sums;
    assert_eq!(s, &want);
    let in_day = activity.days.iter().find(ours).expect("the agent's day");
    assert_eq!((in_day.age, in_day.hour, &in_day.sums), (0, None, s));
    let person = activity.hours.iter().find(|b| b.starter == "person");
    let person = person.expect("the person's hour");
    assert_eq!((person.project.as_str(), person.sums.interrupted), ("q", 1));
    assert_eq!((activity.hours.len(), activity.days.len()), (2, 2));
    assert_eq!((activity.oldest_ms, activity.left_out), (Some(at), 0));
}

#[test]
fn a_starter_counts_its_sessions_gaps_streaks_and_repeats() {
    let dir = tempfile::tempdir().expect("temp");
    small_store(dir.path());
    let activity = read(dir.path(), MOST_BUCKETS);
    // No run here is narrowed, so each starter reads the same without narrowed runs and with them.
    let (every, full): (Vec<_>, Vec<_>) = activity.starters.iter().partition(|s| s.narrowed);
    for (e, f) in every.iter().zip(&full) {
        assert_eq!(
            &StarterSums {
                narrowed: true,
                ..(*f).clone()
            },
            *e
        );
    }
    let ranges: Vec<(u32, &str)> = every.iter().map(|s| (s.days, s.starter.as_str())).collect();
    let want: Vec<(u32, &str)> = [1, 7, 30, 90]
        .into_iter()
        .flat_map(|days| [(days, "Claude Code"), (days, "person")])
        .collect();
    assert_eq!(ranges, want, "every range holds today");
    let agent = every[0];
    assert_eq!((agent.runs, agent.failed), (4, 1));
    assert_eq!((agent.sessions, agent.runs_in_sessions), (Some(1), 4));
    let gap = agent.gap.expect("gaps of 1, 2 and 2 minutes").as_secs_f64();
    assert!((gap - 120.0).abs() < 12.0, "about 2 minutes, not {gap} s");
    assert_eq!(
        agent.to_green,
        Some(1.0),
        "the run after the failure passed"
    );
    assert_eq!(
        (agent.everything, agent.no_cache, agent.args_unknown),
        (3, 1, 0)
    );
    assert_eq!(agent.same_again, 1, "c5 repeated the pass of c4");
    let person = every[1];
    assert_eq!((person.runs, person.sessions, person.gap), (1, None, None));
    assert_eq!((person.to_green, person.args_unknown), (None, 1));
}

#[test]
fn a_command_that_measured_nothing_is_unknown_and_never_zero() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = store(dir.path());
    let mut c = command("c", midnight() + HOUR);
    c.parts = Err("left out".into());
    c.targets.push(unmeasured("t"));
    // A target that never started ran nothing, so it measured nothing it should have.
    c.targets.push(TargetCost {
        wall: Duration::ZERO,
        ..unmeasured("never")
    });
    keep(&mut store, &c);
    let activity = read(dir.path(), MOST_BUCKETS);
    let s = &activity.days[0].sums;
    assert_eq!((s.parts_unknown, s.tests_unknown, s.cpu_unknown), (1, 1, 1));
    assert_eq!((s.reserved_unknown, s.peak_unknown), (1, 1));
    assert_eq!((s.reserved_most, s.peak_most), (None, None));
    assert_eq!(
        (s.waited, s.tests, s.cpu),
        (Duration::ZERO, 0, Duration::ZERO)
    );
}

#[test]
fn a_command_counts_under_the_local_day_and_hour_it_ended_in() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = store(dir.path());
    let midnight = midnight();
    for (id, started) in [
        ("a", midnight - 2 * MINUTE),
        ("b", midnight - 2_000),
        ("c", midnight + MINUTE),
    ] {
        keep(&mut store, &command(id, started));
    }
    let activity = read(dir.path(), MOST_BUCKETS);
    let hours: Vec<(u32, Option<u8>, u64)> = activity
        .hours
        .iter()
        .map(|b| (b.age, b.hour, b.sums.runs))
        .collect();
    assert_eq!(hours, [(0, Some(0), 2), (1, Some(23), 1)]);
    let days: Vec<(u32, String, u64)> = activity
        .days
        .iter()
        .map(|b| (b.age, b.day.clone(), b.sums.runs))
        .collect();
    let today = day_of(midnight);
    let yesterday = day_of(midnight - 1);
    assert_eq!(days, [(0, today, 2), (1, yesterday, 1)]);
    assert_eq!(activity.today.day, day_of(NOW));
}

#[test]
fn the_days_agree_with_the_local_clock_across_every_kept_day() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = store(dir.path());
    let first = midnight() - 91 * DAY;
    let starts: Vec<i64> = (0..300)
        .map(|n| first + n * (7 * HOUR + 13 * MINUTE))
        .collect();
    let starts: Vec<i64> = starts.into_iter().filter(|s| *s < NOW).collect();
    for (n, started) in starts.iter().enumerate() {
        keep(&mut store, &command(&format!("c{n}"), *started));
    }
    let activity = read(dir.path(), MOST_BUCKETS);
    let mut want: Vec<(String, u64)> = Vec::new();
    for started in &starts {
        let day = day_of(started + 4_000);
        match want.last_mut() {
            Some((last, runs)) if *last == day => *runs += 1,
            _ => want.push((day, 1)),
        }
    }
    want.reverse();
    let days: Vec<(String, u64)> = activity
        .days
        .iter()
        .map(|b| (b.day.clone(), b.sums.runs))
        .collect();
    assert_eq!(days, want);
    let recent = starts
        .iter()
        .map(|s| s + 4_000)
        .filter(|e| *e >= midnight() - 7 * DAY);
    let ended: Vec<(String, u8)> = recent.map(|e| (day_of(e), hour_of(e))).collect();
    for b in &activity.hours {
        let runs = ended
            .iter()
            .filter(|(day, hour)| *day == b.day && Some(*hour) == b.hour);
        assert_eq!(runs.count() as u64, b.sums.runs, "{} {:?}", b.day, b.hour);
    }
    assert!(!activity.hours.is_empty());
}

#[test]
fn an_empty_store_has_no_buckets_and_no_oldest_command() {
    let dir = tempfile::tempdir().expect("temp");
    drop(store(dir.path()));
    let activity = activity(&reader(dir.path()), NOW, 90)
        .expect("read")
        .expect("a store");
    assert!(activity.hours.is_empty() && activity.days.is_empty());
    assert!(activity.starters.is_empty());
    assert_eq!((activity.oldest_ms, activity.left_out), (None, 0));
    assert_eq!(activity.today.day, day_of(NOW));
}

#[test]
fn the_bound_keeps_the_newest_buckets_and_counts_the_rest() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = store(dir.path());
    let midnight = midnight();
    let starts = [9, 10, 11].map(|h| midnight + h * HOUR);
    let older = [8, 9].map(|days| midnight - days * DAY + 12 * HOUR);
    for (n, started) in starts.into_iter().chain(older).enumerate() {
        keep(&mut store, &command(&format!("c{n}"), started));
    }
    let activity = read(dir.path(), 2);
    let hours: Vec<Option<u8>> = activity.hours.iter().map(|b| b.hour).collect();
    let want = [11, 10].map(|h| Some(hour_of(midnight + h * HOUR + 4_000)));
    assert_eq!(hours, want);
    let days: Vec<(u32, u64)> = activity.days.iter().map(|b| (b.age, b.sums.runs)).collect();
    assert_eq!(
        days,
        [(0, 3), (8, 1)],
        "today holds every hour, even one left out"
    );
    assert_eq!(activity.left_out, 2, "an hour of today and the oldest day");
}

/// A store an older build wrote is read before this build opens it, from every kept command, and
/// its commands are kept in the summaries with this build's next one; what the older build did
/// not record reads as unknown.
#[test]
fn a_store_from_before_the_summaries_is_read_before_and_after_this_build_opens_it() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let steps = &MIGRATIONS[..usize::try_from(crate::store::COMMANDS_SCHEMA).expect("small")];
    let mut old = Store::open_at(&path, steps).expect("an older store");
    old.batch(|tx| {
        tx.execute(
            "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate, exit,
               whole_ns)
             VALUES ('a', 'p', ?1, 'run', '/w', '0', 0, 4000000000)",
            [midnight() + HOUR],
        )
    })
    .expect("a command");
    drop(old);
    let unread = || activity(&reader(dir.path()), NOW, 90).expect("read");
    let before = unread().expect("read from every kept command");
    assert_eq!(before.days[0].sums.runs, 1);
    let mut store = store(dir.path());
    let queued = unread().expect("read while it waits to be added");
    assert_eq!(queued.days[0].sums.runs, 1);
    let mut b = command("b", midnight() + 2 * HOUR);
    b.project = "q".into();
    keep(&mut store, &b);
    let read = unread().expect("added with this build's command");
    let theirs = read.days.iter().find(|d| d.project == "p").expect("theirs");
    assert_eq!(theirs.starter, "unknown");
    assert_eq!(theirs.sums.reserved_unknown, 1);
    let unknown = read.starters.iter().find(|s| s.starter == "unknown");
    assert_eq!(unknown.expect("the unknown starter").args_unknown, 1);
    let steps = &MIGRATIONS[..usize::try_from(crate::store::COMMANDS_SCHEMA - 2).expect("small")];
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    drop(Store::open_at(&path, steps).expect("a store with no commands"));
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    assert_eq!(activity(&reader, NOW, 90).expect("read"), None);
}
