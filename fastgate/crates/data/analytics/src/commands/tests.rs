use super::*;
use crate::store::MIGRATIONS;
use crate::{Reader, Store};
use std::path::Path;

const NOON: i64 = 1_797_076_800_000;
const DAY: i64 = 86_400_000;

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

fn cost(target: &str, writes: Measured<u64>) -> TargetCost {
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
        log: None,
    }
}

fn command(id: &str, started_ms: i64) -> Command {
    Command {
        id: id.into(),
        project: "p".into(),
        started_ms,
        command: "run".into(),
        worktree: "/w".into(),
        commit: None,
        filter: None,
        fastgate: "0".into(),
        exit: 0,
        whole: Duration::from_secs(4),
        parts: Err("the stages were left out".into()),
        wait_reason: None,
        targets: Vec::new(),
        reused: Vec::new(),
        failures: Vec::new(),
    }
}

fn keep(store: &mut Store, command: &Command) {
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
        "SELECT runs || ' ' || write_bytes || ' ' || write_unknown || ' ' || cpu_unknown FROM day_total",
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
        })
        .into();
    keep(&mut store, &again);
    let day: String = one(
        dir.path(),
        "SELECT runs || ' ' || reused || ' ' || saved_ns || ' ' || write_unknown FROM day_total WHERE target = 't'",
    );
    assert_eq!(day, "1 1 3000000000 0");
    let uncounted: i64 = one(
        dir.path(),
        "SELECT saved_unknown FROM day_total WHERE target = 'never-seen'",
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
    let days: i64 = one(dir.path(), "SELECT count(*) FROM day_total");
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

#[test]
fn commands_causes_and_totals_past_the_limit_are_dropped() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    for (id, at) in [
        ("old", NOON),
        ("new", NOON + (i64::from(KEEP_DAYS) + 2) * DAY),
    ] {
        let mut c = command(id, at);
        c.targets.push(cost("t", Ok(1)));
        keep(&mut store, &c);
    }
    for table in ["command_run", "command_target", "day_total"] {
        let left: i64 = one(dir.path(), &format!("SELECT count(*) FROM {table}"));
        assert_eq!(left, 1, "{table}");
    }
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
fn a_counter_that_goes_back_in_one_boot_never_adds_a_huge_number() {
    let readings = [
        reading("a", NOON - 10, NOON, 4_000_000_000),
        reading("a", NOON - 10, NOON + 1, 70),
    ];
    assert_eq!(days(&readings), [(4_000_000_070, true)]);
}

#[test]
fn what_was_written_reads_back_whole() {
    let dir = tempfile::tempdir().expect("temp");
    let mut store = open(dir.path());
    let now = i64::try_from(fastgate_base::time::now_ms()).expect("now");
    let ms = Duration::from_millis;
    let mut c = command("a", now - 5_000);
    c.commit = Some("abc".into());
    c.filter = Some("--case x".into());
    c.wait_reason = Some("memory".into());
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
            }),
            cpu: Ok(Busy {
                cpu: ms(9_000),
                waiting: None,
            }),
            phases: Ok(Phases {
                build: Some(ms(3_000)),
                ..Phases::default()
            }),
            placement: Some(("disk".into(), None)),
            peak_bytes: Some(7),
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
    let read = read(&reader, 10, 10).expect("read").expect("kept");
    assert_eq!(read.commands, [c]);
    assert_eq!((read.kept, read.oldest_ms), (1, Some(now - 5_000)));
    let [seen] = read.causes.as_slice() else {
        panic!("{:?}", read.causes);
    };
    assert_eq!(
        (seen.commands, seen.case_count, seen.last_command.as_str()),
        (1, 2, "a")
    );
    assert_eq!(seen.cases, ["x", "y"]);
    assert!(seen.places.iter().all(Place::still_fails));
    assert_eq!(read.days.len(), 2);
    assert_eq!(read.days[0].age, read.wholes[0].age);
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
    let older = MIGRATIONS.len() - 1;
    drop(Store::open_at(&path, &MIGRATIONS[..older]).expect("older"));
    let reader = Reader::open(&path, MIGRATIONS).expect("reader");
    assert_eq!(read(&reader, 10, 10).expect("read"), None);
}

#[test]
fn a_view_counts_a_disk_up_to_now_as_the_next_record_will() {
    let before = NOON - DAY;
    let histories: [&[DiskReading]; 5] = [
        &[],
        &[reading("a", before, NOON - 9, 900)],
        &[reading("a", before, before + 5, 900)],
        &[reading("b", before, NOON - 9, 900)],
        &[reading("a", before, NOON - 9, 9_000)],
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
                let read = read(&reader.expect("reader"), 0, 0).expect("read");
                read.expect("kept").disks.pop()
            };
            let last = newest(history);
            let today = Today {
                day: one(
                    dir.path(),
                    &format!("SELECT date({NOON} / 1000, 'unixepoch', 'localtime')"),
                ),
                starts_ms: NOON - 1_000,
                ends_ms: NOON + 1_000,
            };
            let shown = so_far(last.as_ref(), &today, &now);
            let kept = newest(std::slice::from_ref(&now)).expect("a row");
            assert_eq!(shown, DiskDay { age: 0, ..kept }, "{history:?} {booted}");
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
    let read = read(&reader, 0, 10).expect("read").expect("kept");
    read.causes.into_iter().next().expect("a cause")
}

#[test]
fn a_cause_stands_until_the_same_work_passes_and_counts_each_time_it_comes_back() {
    let dir = tempfile::tempdir().expect("temp");
    let one = after(dir.path(), ("a", 0), None, true);
    assert_eq!(
        (one.places[0].still_fails(), one.places[0].came_back),
        (true, 0)
    );
    let part = after(dir.path(), ("b", 1), Some("--case y"), false);
    assert!(
        part.places[0].still_fails(),
        "another filter proves nothing"
    );
    let passed = after(dir.path(), ("c", 2), None, false);
    assert!(!passed.places[0].still_fails());
    let passed = passed.places[0].passed.as_ref().expect("a pass");
    assert_eq!(passed.commit.as_deref(), Some("c"));
    let back = after(dir.path(), ("d", 3), None, true);
    assert_eq!(
        (back.places[0].still_fails(), back.places[0].came_back),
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
