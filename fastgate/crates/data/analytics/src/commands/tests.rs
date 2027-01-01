mod causes;
mod columns;
mod dispatch;
mod held;
mod latest;
mod newest;
mod periods;
mod records;
mod reuse;
mod short_ids;
mod threads;
mod units;
mod upgrade;
mod window;
mod written;
use super::*;
use crate::store::MIGRATIONS;
use crate::{Reader, Store};
use std::path::Path;
use std::time::{Duration, Instant};

const NOON: i64 = 1_797_076_800_000;
const DAY: i64 = 86_400_000;
/// Late enough for every command a test writes near [`NOON`].
const NOW: i64 = NOON + 3_600_000;

fn open(dir: &Path) -> Store {
    Store::open_at(&dir.join("store.sqlite"), MIGRATIONS).expect("open")
}

fn one<T: rusqlite::types::FromSql>(dir: &Path, sql: &str) -> T {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    reader
        .connection()
        .query_row(sql, [], |row| row.get(0))
        .expect(sql)
}

/// Whether nothing has passed in this worktree since the failure.
fn still_fails(place: &Place) -> bool {
    place
        .passed
        .as_ref()
        .is_none_or(|p| p.at_ms <= place.last_ms)
}

pub(crate) fn cost(target: &str, writes: Measured<u64>) -> TargetCost {
    TargetCost {
        kind: "test".into(),
        target: target.into(),
        status: "passed".into(),
        span: None,
        cases: None,
        wall: Duration::from_secs(3),
        writes: writes.map(|bytes| (bytes, "cgroup".into())),
        cpu: Err("no cgroup measured it".into()),
        phases: Ok(Phases::default()),
        placement: None,
        peak_bytes: None,
        waits: Waits::default(),
        held: Held::default(),
        why_ran: None,
        ram_bytes: None,
        ram_skipped: None,
        rebuilt: Vec::new(),
        rerun_cause: None,
        average_bytes: None,
        log: None,
    }
}

pub(crate) fn command(id: &str, started_ms: i64) -> Command {
    Command {
        id: id.into(),
        short_id: None,
        project: "p".into(),
        started_ms,
        command: "run".into(),
        args: None,
        started_by: Starter::Unknown,
        worktree: "/w".into(),
        commit: None,
        filter: None,
        fastgate: "0".into(),
        report: None,
        exit: 0,
        whole: Duration::from_secs(4),
        parts: Err("the stages were left out".into()),
        wait_reason: None,
        wait_kind: None,
        edited: None,
        saved_ms: Some(NOON - 12_000),
        uncommitted: None,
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

pub(crate) fn keep(store: &mut Store, command: &Command) {
    let ended = Ended {
        command: Some(command),
        ..Ended::default()
    };
    record_ended(store, ended).expect("record");
}

#[test]
fn a_day_adds_up_its_runs_and_counts_those_not_measured() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for (id, writes) in [
        ("a", Ok(5)),
        ("b", Err("overlapped".to_owned())),
        ("c", Ok(7)),
    ] {
        let mut c = command(id, NOON);
        c.targets.push(cost("t", writes));
        keep(&mut store, &c);
    }
    let totals: String = one(
        dir.path(),
        "SELECT runs || ' ' || write_bytes || ' ' || write_unknown || ' ' || cpu_unknown FROM target_day",
    );
    assert_eq!(totals, "3 12 1 3");
    let kept: String = one(
        dir.path(),
        "SELECT ifnull(write_bytes, 'unknown') || ': ' || write_reason FROM command_target WHERE command_id = 'b'",
    );
    assert_eq!(kept, "unknown: overlapped");
}

#[test]
fn a_reused_pass_saves_the_time_of_the_run_that_earned_it_and_is_no_run() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let mut fresh = command("a", NOON);
    fresh.targets.push(cost("t", Ok(5)));
    keep(&mut store, &fresh);
    let mut again = command("b", NOON + 1);
    again.reused = ["t", "never-seen"]
        .map(|target| Reused {
            target: target.into(),
            origin: "a".into(),
            saved: None,
            saved_bytes: None,
        })
        .into();
    keep(&mut store, &again);
    let day: String = one(
        dir.path(),
        "SELECT runs || ' ' || reused || ' ' || saved_ns || ' ' || write_unknown FROM target_day WHERE target = 't'",
    );
    assert_eq!(day, "1 1 3000000000 0");
    let uncounted: i64 = one(
        dir.path(),
        "SELECT saved_unknown FROM target_day WHERE target = 'never-seen'",
    );
    assert_eq!(uncounted, 1, "the day says its saved time is too low");
    let unknown: Option<i64> = one(
        dir.path(),
        "SELECT saved_ns FROM command_reused WHERE target = 'never-seen'",
    );
    assert_eq!(unknown, None);
    let history: i64 = one(dir.path(), "SELECT count(*) FROM target_run");
    assert_eq!(history, 0, "the history never holds a reused pass");
}

/// The whole target takes longer than the few cases that it answers for, and nobody timed those.
#[test]
fn a_pass_saves_chosen_cases_the_time_of_a_run_of_the_same_choice() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let history = |id: &str, filter: &str, seconds: u32| {
        format!(
            "INSERT INTO run VALUES ('{id}', 'p', {NOON}, NULL, '/w', 1, NULL, 0, '0', {filter});
             INSERT INTO target_run (run_id, target, status, wall_ns)
             VALUES ('{id}', 't', 'passed', {seconds}000000000);"
        )
    };
    let rows = [history("whole", "NULL", 60), history("some", "'x'", 2)];
    store
        .batch(|tx| tx.execute_batch(&rows.concat()))
        .expect("history");
    for (id, filter, origin) in [
        ("a", None, "whole"),
        ("b", Some("x"), "some"),
        ("c", Some("x"), "whole"),
    ] {
        let mut again = command(id, NOON + 1);
        again.filter = filter.map(str::to_owned);
        again.reused.push(Reused {
            target: "t".into(),
            origin: origin.into(),
            saved: None,
            saved_bytes: None,
        });
        keep(&mut store, &again);
    }
    let saved: String = one(
        dir.path(),
        "SELECT group_concat(command_id || ' ' || ifnull(saved_ns / 1000000000, 'unknown'), ', ')
         FROM (SELECT * FROM command_reused ORDER BY command_id)",
    );
    assert_eq!(saved, "a 60, b 2, c unknown");
}

#[test]
fn a_target_that_never_started_is_kept_and_not_counted() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let mut c = command("a", NOON);
    c.targets.push(TargetCost {
        status: "not_run".into(),
        wall: Duration::ZERO,
        ..cost("t", Err("it never started".into()))
    });
    keep(&mut store, &c);
    let rows: i64 = one(dir.path(), "SELECT count(*) FROM command_target");
    let days: i64 = one(dir.path(), "SELECT count(*) FROM target_day");
    assert_eq!((rows, days), (1, 0));
}

#[test]
fn a_cause_remembers_when_it_was_first_seen() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for (id, at, line) in [("a", NOON, 10), ("b", NOON + DAY, 14)] {
        let mut c = command(id, at);
        c.failures.push(Failed {
            cause: Cause {
                target: "t".into(),
                location: Some(format!("src/a.rs:{line}:5")),
                lines: vec!["got 409".into()],
            },
            case_id: "x".into(),
            status: "failed".into(),
            why: Some("failed".into()),
            same_cause: 0,
            same_cases: Vec::new(),
            rerun: None,
            log: None,
        });
        keep(&mut store, &c);
    }
    let seen: String = one(
        dir.path(),
        "SELECT (last_ms - first_ms) || ' ' || location FROM failure_cause",
    );
    assert_eq!(seen, format!("{DAY} src/a.rs:14:5"));
    let runs: i64 = one(dir.path(), "SELECT count(*) FROM command_failure");
    assert_eq!(runs, 2);
}

/// A command that failed its one target, `days` days after [`NOON`].
fn on_day(id: &str, days: i64) -> Command {
    let mut c = command(id, NOON + days * DAY);
    c.targets.push(cost("t", Ok(1)));
    c.failures.push(Failed {
        cause: Cause {
            target: "t".into(),
            location: None,
            lines: vec![format!("cause of {id}")],
        },
        case_id: "x".into(),
        status: "failed".into(),
        why: None,
        same_cause: 0,
        same_cases: Vec::new(),
        rerun: None,
        log: None,
    });
    c
}

/// How many days these tests keep, which is what a person has who sets nothing.
const KEEP_DAYS: u32 = 90;

/// Clears the store as `days` days after [`NOON`], to the end.
fn cleared(store: &mut Store, days: i64) {
    let until = Instant::now() + Duration::from_secs(600);
    let cleared = clear(store, KEEP_DAYS, NOON + days * DAY, until).expect("cleared");
    assert!(!cleared.unfinished);
}

const KEPT: [&str; 5] = [
    "command_run",
    "command_target",
    "target_day",
    "command_day",
    "failure_cause",
];

#[test]
fn the_newest_days_with_commands_are_kept_and_one_before_them_goes_with_its_causes() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let days = i64::from(KEEP_DAYS);
    for day in 0..days {
        keep(&mut store, &on_day(&format!("d{day}"), day));
    }
    let count = |table: &str| one::<i64>(dir.path(), &format!("SELECT count(*) FROM {table}"));
    assert_eq!(KEPT.map(count), [days; 5]);
    keep(&mut store, &on_day("next", days));
    assert_eq!(KEPT.map(count), [days + 1; 5], "a write clears nothing");
    cleared(&mut store, days);
    assert_eq!(KEPT.map(count), [days; 5]);
    assert_eq!(
        one::<i64>(
            dir.path(),
            "SELECT count(*) FROM command_run WHERE id = 'd0'"
        ),
        0
    );
    // Months without a command take nothing away but the one day the new one needs.
    keep(&mut store, &on_day("after a pause", days + 300));
    cleared(&mut store, days + 300);
    assert_eq!(KEPT.map(count), [days; 5]);
}

/// The first look after a person set a smaller number has a whole year to drop.
#[test]
fn a_clean_up_that_the_time_stops_leaves_whole_days_and_the_next_one_goes_on() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for day in 0..10 {
        keep(&mut store, &on_day(&format!("d{day}"), day));
    }
    let count = |table: &str| one::<i64>(dir.path(), &format!("SELECT count(*) FROM {table}"));
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("a reader");
    let mut one_step = || {
        let would = would_clear(&reader, 7, NOON + 9 * DAY).expect("a look");
        let cleared = clear(&mut store, 7, NOON + 9 * DAY, Instant::now()).expect("cleared");
        (
            would.into_values().sum::<u64>(),
            cleared.days,
            cleared.unfinished,
        )
    };
    for left in [9, 8] {
        assert_eq!(one_step(), (left - 6, 1, true));
        let causes = 10;
        let left = i64::try_from(left).expect("a count");
        assert_eq!(KEPT.map(count), [left, left, left, left, causes]);
    }
    let newest = "SELECT min(started_ms) FROM command_run";
    assert_eq!(
        one::<i64>(dir.path(), newest),
        NOON + 2 * DAY,
        "the oldest first"
    );
    assert_eq!(one_step(), (1, 1, false));
    assert_eq!(
        KEPT.map(count),
        [7; 5],
        "the last day takes the causes along"
    );
    assert_eq!(one_step(), (0, 0, false));
    assert_eq!(KEPT.map(count), [7; 5]);
}

#[test]
fn one_wrong_date_takes_away_at_most_the_oldest_day_and_is_not_shown() {
    for wrong in [400, -400] {
        let dir = tempfile::tempdir().expect("temp");
        let mut store = open(dir.path());
        let days = i64::from(KEEP_DAYS);
        for day in 1 - days..=0 {
            keep(&mut store, &on_day(&format!("d{day}"), day));
        }
        keep(&mut store, &on_day("wrong", wrong));
        keep(&mut store, &on_day("right again", 0));
        if wrong > 0 {
            cleared(&mut store, wrong);
        }
        cleared(&mut store, 0);
        let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
        let read = read(&reader, NOON, (Listing::all(500), 500))
            .expect("read")
            .expect("kept");
        assert!(read.kept >= u64::from(KEEP_DAYS), "{wrong}: {}", read.kept);
        assert_eq!(read.ahead, u64::from(wrong > 0));
        // One far behind is the oldest there is, and goes at once.
        assert!(wrong < 0 || read.commands.iter().all(|c| c.id != "wrong"));
        assert_eq!(read.commands[0].id, "right again");
        assert!(
            wrong < 0
                || read
                    .causes
                    .iter()
                    .all(|c| c.cause.lines != ["cause of wrong"])
        );
        assert!(read.commands.iter().any(|c| c.id == "d-88"));
        assert!(read.causes.len() >= KEEP_DAYS as usize);
        let oldest = read.days.iter().map(|day| day.age).max();
        assert!(oldest >= Some(KEEP_DAYS - 2), "{oldest:?}");
        keep(&mut store, &on_day("next", 1));
        cleared(&mut store, 1);
        let behind =
            format!("SELECT count(*) FROM command_run WHERE started_ms < {NOON} - 399 * {DAY}");
        assert_eq!(one::<i64>(dir.path(), &behind), 0);
    }
}

#[test]
fn days_after_today_take_no_room_from_the_days_up_to_it() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let days = i64::from(KEEP_DAYS);
    let count = |sql: &str| one::<i64>(dir.path(), sql);
    let all = "SELECT count(*) FROM command_day";
    let disks = "SELECT count(*) FROM disk_day";
    let mut write = |day: i64| {
        let disks = &[reading("a", NOON - 900 * DAY, NOON + day * DAY, 1)];
        let command = on_day(&format!("d{day}"), day);
        let command = Some(&command);
        let ended = Ended {
            command,
            disks,
            ..Ended::default()
        };
        record_ended(&mut store, ended).expect("record");
        cleared(&mut store, day);
    };
    // The clock was ahead for five days, then right for as many days as are kept, and more.
    (400..405).for_each(&mut write);
    (0..days + 3).for_each(&mut write);
    assert_eq!(count(all), days + 5);
    let wrong = format!("SELECT count(*) FROM command_run WHERE started_ms > {NOON} + 399 * {DAY}");
    assert_eq!(count(&wrong), 5);
    // Then far behind for longer than is kept: every true day stays, and the store stops growing.
    (-500..-500 + days + 9).for_each(&mut write);
    assert_eq!(count(all), 2 * days);
    assert_eq!(count("SELECT count(*) FROM command_run"), 2 * days);
    let newest = format!(
        "SELECT count(*) FROM command_run WHERE started_ms >= {NOON} + 8 * {DAY}
           AND started_ms < {NOON} + 399 * {DAY}"
    );
    assert_eq!(
        count(&newest),
        days - 5,
        "the true days beside the wrong ones"
    );
    assert!(count(disks) <= 2 * days);
}

#[test]
fn causes_dated_ahead_never_fill_the_list() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    keep(&mut store, &on_day("true", 0));
    let mut ahead = on_day("ahead", 400);
    ahead.failures = (0..100)
        .flat_map(|n| on_day(&format!("ahead {n}"), 400).failures)
        .collect();
    for (n, failure) in ahead.failures.iter_mut().enumerate() {
        failure.case_id = format!("case {n}");
    }
    // It also met the true cause, which is then not the first time.
    ahead.failures.extend(on_day("true", 400).failures);
    keep(&mut store, &ahead);
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(5), 5))
        .expect("read")
        .expect("kept");
    let shown: Vec<_> = read.causes.iter().map(|c| &c.cause.lines[0]).collect();
    assert_eq!(shown, ["cause of true"]);
    assert_eq!(read.causes[0].last_ms, NOON + 4_000);
}

/// The step that first kept commands has been used, so its tables are converted as they are.
#[test]
fn a_store_of_the_first_commands_schema_keeps_its_commands_and_disks() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut first = Store::open_at(&path, &MIGRATIONS[..8]).expect("first");
    first
        .batch(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate,
                   exit, whole_ns) VALUES ('a', 'p', {NOON}, 'run', '/w', '0', 3, 1);
                 INSERT INTO day_total VALUES
                   ('2026-01-02', 'p', 'test', 't', '/w', 1, 0, 0, 1, 0, 0, 1, 0, 1, 0, 0, 0, 0);
                 INSERT INTO disk_day VALUES
                   ('2026-12-11', 'd', 10, 5, 'boot', 900, {NOON} - {DAY}, 1),
                   ('2026-12-12', 'd', 20, 6, 'boot', 950, {NOON}, 0);"
            ))
        })
        .expect("rows");
    drop(first);
    let mut store = open(dir.path());
    let text = |sql: &str| one::<String>(dir.path(), sql);
    let day = format!("SELECT date({NOON} / 1000, 'unixepoch', 'localtime')");
    assert_eq!(
        text("SELECT group_concat(day, ' ') FROM (SELECT day FROM command_day ORDER BY day)"),
        format!("2026-01-02 {}", text(&day))
    );
    assert_eq!(
        text("SELECT day || ' ' || boot || ' ' || counter FROM disk_last"),
        "2026-12-12 boot 950"
    );
    assert_eq!(
        text("SELECT group_concat(bytes || ' ' || partial, ', ') FROM disk_day"),
        "10 1, 20 0"
    );
    keep(&mut store, &on_day("b", 1));
    let ended = Ended {
        disks: &[reading("boot", NOON - 5 * DAY, NOON + DAY, 990)],
        ..Ended::default()
    };
    record_ended(&mut store, ended).expect("record");
    assert_eq!(
        one::<i64>(dir.path(), "SELECT sum(bytes) FROM disk_day"),
        70
    );
}

/// A view of this build can be opened before any command of it has run.
#[test]
fn a_store_that_only_the_build_before_wrote_is_read_whole() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut before = Store::open_at(&path, &MIGRATIONS[..9]).expect("before");
    before
        .batch(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate,
                   exit, whole_ns) VALUES ('a', 'p', {NOON}, 'run', '/w', '0', 0, 1);
                 INSERT INTO command_target (command_id, kind, target, status, wall_ns)
                   VALUES ('a', 'test', 't', 'passed', 5);"
            ))
        })
        .expect("rows");
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(5), 5))
        .expect("read")
        .expect("kept");
    let [command] = read.commands.as_slice() else {
        panic!("{:?}", read.commands);
    };
    assert_eq!((&command.args, &command.edited), (&None, &None));
    assert_eq!((command.grant_bytes, command.grant_threads), (None, None));
    assert_eq!(command.targets[0].average_bytes, None);
    assert_eq!(command.started_by, Starter::Unknown);
}

/// A build at schema 13 shares the home with this one until it is updated.
#[test]
fn the_build_before_the_means_still_opens_and_writes_a_store_that_has_them() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut c = command("a", NOON - 5_000);
    c.grant_threads = Some(24);
    c.targets = vec![TargetCost {
        waits: Waits::default(),
        held: Held::default(),
        why_ran: None,
        average_bytes: Some(4),
        ..cost("api", Ok(5))
    }];
    keep(&mut open(dir.path()), &c);
    let older = &MIGRATIONS[..13];
    let mut before = Store::open_at(&path, older).expect("the older build opens it");
    before
        .batch(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate,
                   exit, whole_ns, grant_bytes) VALUES ('b', 'p', {NOON}, 'run', '/w', '0', 0, 1, 2);
                 INSERT INTO command_target (command_id, kind, target, status, wall_ns, peak_bytes)
                   VALUES ('b', 'test', 't', 'passed', 5, 9);"
            ))
        })
        .expect("the older build writes it");
    let reader = Reader::open(&path, older).expect("the older build reads it");
    let schema = reader.schema();
    assert_eq!(
        (schema.written, schema.oldest),
        (MIGRATIONS.len() as u32, 4)
    );
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(5), 5))
        .expect("read")
        .expect("kept");
    let [theirs, ours] = read.commands.as_slice() else {
        panic!("{:?}", read.commands);
    };
    c.short_id = Some(c.made_short_id());
    assert_eq!(ours, &c);
    assert_eq!((theirs.grant_bytes, theirs.grant_threads), (Some(2), None));
    assert_eq!(theirs.targets[0].peak_bytes, Some(9));
    assert_eq!(theirs.targets[0].average_bytes, None);
}

/// A store at schema 13 that no command of this build has written yet reads whole.
#[test]
fn a_store_without_the_means_reads_them_as_unknown() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut before = Store::open_at(&path, &MIGRATIONS[..13]).expect("before");
    before
        .batch(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate,
                   exit, whole_ns, grant_bytes) VALUES ('a', 'p', {NOON}, 'run', '/w', '0', 0, 1, 2);
                 INSERT INTO command_target (command_id, kind, target, status, wall_ns, peak_bytes)
                   VALUES ('a', 'test', 't', 'passed', 5, 9);"
            ))
        })
        .expect("rows");
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(5), 5))
        .expect("read")
        .expect("kept");
    let [command] = read.commands.as_slice() else {
        panic!("{:?}", read.commands);
    };
    assert_eq!(
        (command.grant_bytes, command.grant_threads),
        (Some(2), None)
    );
    let [target] = command.targets.as_slice() else {
        panic!("{:?}", command.targets);
    };
    assert_eq!((target.peak_bytes, target.average_bytes), (Some(9), None));
}

/// A target's day counts the runs its summary holds, and the wall time of the measured ones goes
/// with their processor time; a run gone before the summaries were filled is in neither.
#[test]
fn the_wall_time_of_measured_runs_goes_with_their_processor_time() {
    let ms = Duration::from_millis;
    for gone_before_the_summaries in [false, true] {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("store.sqlite");
        let mut older = Store::open_at(&path, &MIGRATIONS[..15]).expect("the build before");
        for (id, wall, cpu) in [("a", 300, true), ("b", 500, false), ("c", 700, true)] {
            let mut c = command(id, NOON);
            c.targets.push(TargetCost {
                wall: ms(wall),
                cpu: if cpu {
                    Ok(Busy {
                        cpu: ms(2 * wall),
                        waiting: None,
                    })
                } else {
                    Err("no cgroup measured it".into())
                },
                ..cost("t", Ok(1))
            });
            keep(&mut older, &c);
        }
        if gone_before_the_summaries {
            older
                .batch(|tx| tx.execute("DELETE FROM command_run WHERE id = 'a'", []))
                .expect("gone");
        }
        drop(older);
        drop(open(dir.path()));
        let reader = Reader::open(&path, MIGRATIONS).expect("reader");
        let read = read(&reader, NOW, (Listing::all(0), 0))
            .expect("read")
            .expect("kept");
        let want = match gone_before_the_summaries {
            false => (ms(2_000), ms(1_000)),
            true => (ms(1_400), ms(700)),
        };
        assert_eq!((read.days[0].cpu, read.days[0].cpu_wall), want);
    }
}

#[test]
fn the_wall_time_of_split_runs_leaves_out_a_run_that_did_not_split_its_time() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let ms = Duration::from_millis;
    for (id, wall, split) in [("a", 300, true), ("b", 500, false), ("c", 700, true)] {
        let mut c = command(id, NOON);
        c.targets.push(TargetCost {
            wall: ms(wall),
            phases: if split {
                Ok(Phases::default())
            } else {
                Err("it was stopped".into())
            },
            ..cost("t", Ok(1))
        });
        keep(&mut store, &c);
    }
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(0), 0))
        .expect("read")
        .expect("kept");
    let day = &read.days[0];
    assert_eq!((day.wall, day.phases_unknown), (ms(1_500), 1));
    assert_eq!(day.phases_wall, ms(1_000));
}

#[test]
fn a_reading_dated_ahead_blocks_no_later_one_and_its_day_is_not_shown() {
    let booted = NOON - 5 * DAY;
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for (at, counter) in [
        (NOON, 100),
        (NOON + 400 * DAY, 150),
        (NOON + 60_000, 170),
        (NOON + 120_000, 200),
    ] {
        let ended = Ended {
            disks: &[reading("a", booted, at, counter)],
            ..Ended::default()
        };
        record_ended(&mut store, ended).expect("record");
    }
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let read = read(&reader, NOON, (Listing::all(0), 0))
        .expect("read")
        .expect("kept");
    let shown: Vec<_> = read
        .disks
        .iter()
        .map(|d| (d.age, d.bytes, d.partial))
        .collect();
    // The 50 bytes counted under the wrong date are missing, and the day says so.
    assert_eq!(shown, [(0, 50, true)]);
}

#[test]
fn a_command_with_no_start_is_refused_and_nothing_is_written() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let unset = command("a", 0);
    let ended = Ended {
        command: Some(&unset),
        ..Ended::default()
    };
    assert_eq!(
        record_ended(&mut store, ended).expect_err("0").code.id,
        "FG5012"
    );
    let left: i64 = one(dir.path(), "SELECT count(*) FROM command_run");
    assert_eq!(left, 0);
}

fn reading(boot: &str, booted_ms: i64, read_ms: i64, counter: u64) -> DiskReading {
    DiskReading {
        disk: "d".into(),
        boot: boot.into(),
        booted_ms,
        read_ms,
        counter,
    }
}

/// Each day's bytes and whether they are a floor, oldest first.
fn days(readings: &[DiskReading]) -> Vec<(i64, bool)> {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for reading in readings {
        let ended = Ended {
            disks: std::slice::from_ref(reading),
            ..Ended::default()
        };
        record_ended(&mut store, ended).expect("record");
    }
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let mut rows = reader
        .connection()
        .prepare("SELECT bytes, partial FROM disk_day ORDER BY day")
        .expect("prepare");
    let rows = rows
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("rows");
    rows.map(|row| row.expect("row")).collect()
}

#[test]
fn a_disk_counts_from_its_first_reading_and_adds_only_what_is_new() {
    let booted = NOON - 5 * DAY;
    let readings = [
        reading("a", booted, NOON, 900),
        reading("a", booted, NOON + 2, 950),
        // Written late by a run that ended first.
        reading("a", booted, NOON + 1, 920),
        reading("a", booted, NOON + DAY, 1_000),
    ];
    assert_eq!(days(&readings), [(50, false), (50, false)]);
}

#[test]
fn a_restart_counts_from_zero_and_marks_the_day_whose_end_was_lost() {
    let same_day = [
        reading("a", NOON - 5 * DAY, NOON, 900),
        reading("b", NOON + 10, NOON + 20, 30),
    ];
    assert_eq!(days(&same_day), [(30, true)]);
    let next_day = [
        reading("a", NOON - 5 * DAY, NOON, 900),
        reading("a", NOON - 5 * DAY, NOON + 5, 940),
        reading("b", NOON + DAY - 10, NOON + DAY, 30),
    ];
    assert_eq!(days(&next_day), [(40, true), (30, false)]);
}

#[test]
fn a_lower_counter_in_one_boot_is_an_older_reading_and_adds_nothing() {
    let terabytes = 3_000_000_000_000;
    let booted = NOON - 5 * DAY;
    let readings = [
        reading("a", booted, NOON, terabytes),
        reading("a", booted, NOON + 5, terabytes + 500_000),
        // A run that ended at the same time, with its counter read first and its clock last.
        reading("a", booted, NOON + 6, terabytes + 400_000),
        reading("a", booted, NOON + 7, terabytes + 600_000),
    ];
    assert_eq!(days(&readings), [(600_000, false)]);
}

#[test]
fn a_disk_attached_again_makes_its_day_a_floor() {
    let readings = [
        reading("a", NOON - 10, NOON, 4_000_000_000),
        reading("a", NOON - 10, NOON + 3_600_000, 70),
        // Counting goes on from there.
        reading("a", NOON - 10, NOON + 3_700_000, 170),
    ];
    assert_eq!(days(&readings), [(4_000_000_100, true)]);
}

#[test]
fn what_was_written_reads_back_whole() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let now = NOON;
    let ms = Duration::from_millis;
    let mut c = command("a", now - 5_000);
    c.commit = Some("abc".into());
    c.filter = Some("--case x".into());
    c.wait_reason = Some("8 GiB is free".into());
    c.wait_kind = Some("memory".into());
    c.args = Some(vec!["--set".into(), "a = \"b c\"".into()]);
    c.edited = Some("Files changed.".into());
    c.grant_bytes = Some(1 << 33);
    c.report = Some("/h/1/report.json".into());
    c.grant_threads = Some(24);
    c.started_by = Starter::from_parts(Some("agent"), Some("Codex".into()), Some("1f".into()));
    c.exit = 1;
    c.parts = Ok(Parts {
        waited: ms(1_000),
        built: ms(3_000),
        ..Parts::default()
    });
    c.targets = vec![
        TargetCost {
            status: "failed".into(),
            span: Some((ms(1_000), ms(4_000))),
            cases: Some(Cases {
                passed: 4,
                failed: 1,
                skipped: 0,
                not_run: 2,
                overlap: Some(3),
            }),
            cpu: Ok(Busy {
                cpu: ms(9_000),
                waiting: None,
            }),
            phases: Ok(Phases {
                build: Some(ms(3_000)),
                ..Phases::default()
            }),
            placement: Some(("disk".into(), Some("no budget".into()))),
            peak_bytes: Some(7),
            waits: Waits::default(),
            held: Held::default(),
            why_ran: None,
            average_bytes: Some(4),
            log: Some("/l".into()),
            ..cost("api", Ok(5))
        },
        TargetCost {
            span: Some((ms(2_000), ms(4_000))),
            phases: Err("a part did not say".into()),
            ..cost("web", Err("overlapped".into()))
        },
    ];
    c.failures = vec![Failed {
        cause: Cause {
            target: "api".into(),
            location: Some("a.rs:1".into()),
            lines: vec!["left: 1".into(), "right: 2".into()],
        },
        case_id: "x".into(),
        status: "failed".into(),
        why: None,
        same_cause: 1,
        same_cases: vec!["y".into()],
        rerun: Some("fastgate run api".into()),
        log: None,
    }];
    keep(&mut store, &c);
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(10), 10))
        .expect("read")
        .expect("kept");
    c.short_id = Some(c.made_short_id());
    assert_eq!(read.commands, [c]);
    assert_eq!((read.kept, read.oldest_ms), (1, Some(now - 5_000)));
    let [seen] = read.causes.as_slice() else {
        panic!("{:?}", read.causes);
    };
    assert_eq!(
        (seen.commands, seen.case_count, seen.last.command.as_str()),
        (1, 2, "a")
    );
    assert_eq!(seen.cases, ["x", "y"]);
    assert!(seen.places.iter().all(still_fails));
    assert_eq!(read.days.len(), 2);
    assert_eq!(read.days[0].age, read.command_days[0].age);
    assert_eq!(read.days[0].first_commit.as_deref(), Some("abc"));
    assert!(
        read.days[0].full.is_empty(),
        "a filtered run is no full one"
    );
}

#[test]
fn a_store_an_older_build_made_holds_no_commands_and_says_so() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    drop(Store::open_at(&path, &MIGRATIONS[..7]).expect("older"));
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    assert_eq!(
        read(&reader, NOW, (Listing::all(10), 10)).expect("read"),
        None
    );
}

#[test]
fn a_view_counts_a_disk_up_to_now_as_the_next_record_will() {
    let before = NOON - DAY;
    let histories: [&[DiskReading]; 6] = [
        &[],
        &[reading("a", before, NOON - 9, 900)],
        &[reading("a", before, before + 5, 900)],
        &[reading("b", before, NOON - 9, 900)],
        &[reading("a", before, NOON - 9, 9_000)],
        &[reading("a", before, NOON - 600_000, 9_000)],
    ];
    for history in histories {
        for booted in [before, NOON - 20] {
            let now = reading("a", booted, NOON, 950);
            let dir = tempfile::tempdir().expect("temp");
            let newest = |readings: &[DiskReading]| {
                let mut store = open(dir.path());
                for reading in readings {
                    let disks = std::slice::from_ref(reading);
                    let ended = Ended {
                        disks,
                        ..Ended::default()
                    };
                    record_ended(&mut store, ended).expect("record");
                }
                let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS);
                let read =
                    read(&reader.expect("reader"), NOON, (Listing::all(0), 0)).expect("read");
                let mut read = read.expect("kept");
                (read.disk_last.pop(), read.disks)
            };
            let (last, days) = newest(history);
            let today = Today {
                day: one(
                    dir.path(),
                    &format!("SELECT date({NOON} / 1000, 'unixepoch', 'localtime')"),
                ),
                starts_ms: NOON - 1_000,
                ends_ms: NOON + 1_000,
            };
            let kept = days.iter().find(|row| row.day == today.day);
            let shown = so_far(last.as_ref(), kept, &today, &now);
            let (_, after) = newest(std::slice::from_ref(&now));
            assert_eq!(Some(&shown), after.last(), "{history:?} {booted}");
        }
    }
}

/// Writes one command of target `api` and gives the one cause as it stands after it.
fn after(
    dir: &std::path::Path,
    (id, minute): (&str, i64),
    filter: Option<&str>,
    fails: bool,
) -> Seen {
    let mut c = command(id, NOON + minute * 60_000);
    c.filter = filter.map(str::to_owned);
    c.commit = Some(id.to_owned());
    c.targets = vec![TargetCost {
        status: if fails { "failed" } else { "passed" }.into(),
        ..cost("api", Ok(5))
    }];
    if fails {
        c.exit = 1;
        c.failures = vec![Failed {
            cause: Cause {
                target: "api".into(),
                location: None,
                lines: vec!["boom".into()],
            },
            case_id: "x".into(),
            status: "failed".into(),
            why: None,
            same_cause: 0,
            same_cases: Vec::new(),
            rerun: None,
            log: None,
        }];
    }
    keep(&mut open(dir), &c);
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let read = read(&reader, NOW, (Listing::all(0), 10))
        .expect("read")
        .expect("kept");
    read.causes.into_iter().next().expect("a cause")
}

#[test]
fn a_cause_stands_until_the_same_work_passes_and_counts_each_time_it_comes_back() {
    let dir = tempfile::tempdir().expect("temp");
    let one = after(dir.path(), ("a", 0), None, true);
    assert_eq!(
        (still_fails(&one.places[0]), one.places[0].came_back),
        (true, 0)
    );
    let part = after(dir.path(), ("b", 1), Some("--case y"), false);
    assert!(
        still_fails(&part.places[0]),
        "another filter proves nothing"
    );
    let passed = after(dir.path(), ("c", 2), None, false);
    assert!(!still_fails(&passed.places[0]));
    let passed = passed.places[0].passed.as_ref().expect("a pass");
    assert_eq!(passed.commit.as_deref(), Some("c"));
    let back = after(dir.path(), ("d", 3), None, true);
    assert_eq!(
        (still_fails(&back.places[0]), back.places[0].came_back),
        (true, 1)
    );
    assert_eq!(
        (back.commands, back.first_commit.as_deref()),
        (2, Some("a"))
    );
}

#[test]
fn a_brief_writers_rows_are_read_at_once_and_copied_by_the_next_writer() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    drop(open(dir.path()));
    let before = std::fs::metadata(&path).expect("store").len();
    let wait = Duration::from_secs(1);
    let mut store = Store::open_brief_at(&path, wait).expect("open");
    keep(&mut store, &command("a", NOON));
    drop(store);
    let log = dir.path().join("store.sqlite-wal");
    assert!(log.exists(), "the rows wait in the log");
    assert_eq!(std::fs::metadata(&path).expect("store").len(), before);
    let count = "SELECT count(*) FROM command_run";
    assert_eq!(one::<i64>(dir.path(), count), 1);
    keep(&mut open(dir.path()), &command("b", NOON + 1));
    assert!(!log.exists(), "the next writer copied them");
    assert_eq!(one::<i64>(dir.path(), count), 2);
}

/// A store at schema 14 keeps its case counts, and how many overlapped is unknown.
#[test]
fn a_store_without_the_overlap_reads_it_as_unknown() {
    let dir = tempfile::tempdir().expect("temp");
    let path = dir.path().join("store.sqlite");
    let mut before = Store::open_at(&path, &MIGRATIONS[..14]).expect("before");
    before
        .batch(|tx| {
            tx.execute_batch(&format!(
                "INSERT INTO command_run (id, project, started_ms, command, worktree, fastgate,
                   exit, whole_ns) VALUES ('a', 'p', {NOON}, 'run', '/w', '0', 0, 1);
                 INSERT INTO command_target (command_id, kind, target, status, wall_ns,
                   passed, failed, skipped, not_run) VALUES ('a', 'test', 't', 'passed', 5, 4, 0, 0, 0);"
            ))
        })
        .expect("rows");
    let overlap = |migrations| {
        let reader = Reader::open(&path, migrations).expect("reader");
        let read = read(&reader, NOW, (Listing::all(5), 5))
            .expect("read")
            .expect("kept");
        let cases = read.commands[0].targets[0].cases.expect("cases");
        (cases.passed, cases.overlap)
    };
    assert_eq!(overlap(MIGRATIONS), (4, None));
    drop(before);
    drop(Store::open_at(&path, MIGRATIONS).expect("after"));
    assert_eq!(overlap(MIGRATIONS), (4, None));
}

#[test]
fn the_list_of_one_project_holds_its_newest_commands_behind_newer_ones_of_others() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let at = |n: i64| NOON - 600_000 + n * 1_000;
    for n in 0..41 {
        let mut c = command(&format!("quiet-{n}"), at(n));
        c.project = "quiet".into();
        keep(&mut store, &c);
    }
    for n in 41..161 {
        keep(&mut store, &command(&format!("busy-{n}"), at(n)));
    }
    let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("reader");
    let ids = |listing: Listing<'_>| {
        let read = read(&reader, NOW, (listing, 0))
            .expect("read")
            .expect("kept");
        read.commands.into_iter().map(|c| c.id).collect::<Vec<_>>()
    };
    let quiet = ids(Listing {
        project: Some("quiet"),
        ..Listing::all(100)
    });
    let newest_first: Vec<String> = (0..41).rev().map(|n| format!("quiet-{n}")).collect();
    assert_eq!(quiet, newest_first);
    // A project left out takes no place, so the others' older commands come into the list.
    let without = ["busy".to_owned(), "p".to_owned()];
    let left = ids(Listing {
        without: &without,
        ..Listing::all(100)
    });
    assert_eq!(left, newest_first);
    let all = ids(Listing::all(100));
    assert_eq!(all.len(), 100);
    assert_eq!(all[0], "busy-160");
    assert!(all.iter().all(|id| id.starts_with("busy-")));
}
