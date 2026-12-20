//! The summaries agree however their commands arrive: one at a time, all at once when they fill
//! from the kept rows, or written by an older build in between; and a day's summaries go with it.

use super::{
    DAY, HOUR, MINUTE, NOW, agent, command, keep, measured, midnight, reader, reused, store,
    unmeasured,
};
use crate::commands::read::activity::{Activity, activity};
use crate::commands::{Command, KEEP_DAYS, Parts};
use crate::store::{MIGRATIONS, OVERLAP_SCHEMA};
use crate::{Reader, Store};
use fastgate_base::starter::Starter;
use std::path::Path;
use std::time::Duration;

/// Commands of two agents' sessions, a person and a script over ten days, two projects, every way
/// to end, with measured, unmeasured and reused targets, and arguments that repeat and differ.
fn varied() -> Vec<Command> {
    let first = midnight() - 9 * DAY + 7 * HOUR;
    (0..120_i64)
        .map(|n| {
            let mut c = command(&format!("c{n:03}"), first + n * (113 * MINUTE + 7_000));
            c.project = ["p", "q"][usize::try_from(n % 2).expect("small")].into();
            c.started_by = match n % 5 {
                0 => Starter::Person,
                1 => Starter::Script,
                2 => agent(&format!("s{}", n / 15)),
                _ => Starter::Agent {
                    name: "Codex".into(),
                    session: Some(format!("x{}", n / 20)),
                },
            };
            c.exit = [0, 1, 0, 0, 1, 2, 0, 130, 0][usize::try_from(n % 9).expect("small")];
            c.commit = Some(format!("k{}", n / 6));
            c.args = match n % 7 {
                0 => None,
                1 | 2 => Some(vec!["--all".into()]),
                3 => Some(vec!["--no-cache".into()]),
                _ => Some(Vec::new()),
            };
            c.whole = Duration::from_millis(u64::try_from(2_000 + n * 997).expect("small"));
            if n % 4 == 0 {
                c.parts = Err("not split".into());
            } else {
                c.parts = Ok(Parts {
                    waited: Duration::from_millis(300),
                    built: Duration::from_millis(700),
                    tested: c.whole - Duration::from_millis(1_000),
                    ..Parts::default()
                });
            }
            c.grant_bytes = (n % 3 != 0).then_some(u64::try_from(n).expect("small") * 1_000);
            c.wait_kind = (n % 6 == 0).then(|| "memory".into());
            c.targets.push(measured("t1"));
            if n % 5 == 3 {
                c.targets.push(unmeasured("t2"));
            }
            if n % 4 == 1 {
                c.reused = reused(&["t1", "gone"]);
            }
            c
        })
        .chain((0..2).map(|n| {
            // A session that passes twice in a row with the same commit and arguments.
            let mut c = command(&format!("r{n}"), midnight() + 11 * HOUR + n * MINUTE);
            c.started_by = agent("repeats");
            c
        }))
        .collect()
}

fn read(dir: &Path) -> Activity {
    activity(&reader(dir), NOW)
        .expect("read")
        .expect("summaries up to date")
}

/// The build before the summaries, which writes commands and knows nothing of them.
fn older(dir: &Path) -> Store {
    let steps = &MIGRATIONS[..usize::try_from(OVERLAP_SCHEMA).expect("small")];
    Store::open_at(&dir.join("store.sqlite"), steps).expect("the older build")
}

#[test]
fn summaries_kept_one_command_at_a_time_match_those_filled_from_the_kept_rows() {
    let commands = varied();
    let (last, before) = commands.split_last().expect("commands");
    let one_by_one = tempfile::tempdir().expect("temp");
    let mut ours = store(one_by_one.path());
    for c in &commands {
        keep(&mut ours, c);
    }
    let filled = tempfile::tempdir().expect("temp");
    let mut old = older(filled.path());
    for c in before {
        keep(&mut old, c);
    }
    drop(old);
    keep(&mut store(filled.path()), last);
    let (want, got) = (read(one_by_one.path()), read(filled.path()));
    assert_eq!(got, want);
    let runs: u64 = want.days.iter().map(|d| d.sums.runs).sum();
    assert_eq!(runs, commands.len() as u64);
    assert!(
        want.starters
            .iter()
            .any(|s| s.gap.is_some() && s.to_green.is_some())
    );
    assert!(want.starters.iter().any(|s| s.same_again > 0));
}

/// The view only reads, and an older build in another checkout keeps adding commands, so a read
/// adds the waiting ones itself and is never left blank.
#[test]
fn a_read_counts_an_older_builds_commands_before_they_are_added() {
    let commands = varied();
    let one_by_one = tempfile::tempdir().expect("temp");
    let mut ours = store(one_by_one.path());
    let mixed = tempfile::tempdir().expect("temp");
    // This build has opened the store once, so it has summaries for the older build's commands to
    // wait for.
    drop(store(mixed.path()));
    for (n, c) in commands.iter().enumerate() {
        keep(&mut ours, c);
        match n % 3 {
            // A build that knows the summaries is open beside the older one the whole time.
            0 => keep(&mut older(mixed.path()), c),
            _ => keep(&mut store(mixed.path()), c),
        }
        assert_eq!(
            read(mixed.path()),
            read(one_by_one.path()),
            "after command {n}"
        );
    }
}

#[test]
fn a_dropped_day_takes_its_summaries_whichever_build_drops_it() {
    for drop_with_older in [false, true] {
        let dir = tempfile::tempdir().expect("temp");
        let mut ours = store(dir.path());
        let days = i64::from(KEEP_DAYS);
        for day in 0..days {
            let mut c = command(&format!("d{day}"), NOW - (days - day) * DAY);
            c.started_by = agent(&format!("s{day}"));
            keep(&mut ours, &c);
        }
        let count = |table: &str| -> i64 {
            let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("r");
            let sql = format!("SELECT count(DISTINCT day) FROM {table}");
            reader
                .connection()
                .query_row(&sql, [], |row| row.get(0))
                .expect(table)
        };
        assert_eq!(count("hour_sum"), days);
        let next = command("next", NOW);
        match drop_with_older {
            true => keep(&mut older(dir.path()), &next),
            false => keep(&mut ours, &next),
        }
        for table in ["hour_sum", "session_day", "session_state"] {
            // This build's command adds today; the older build's waits to be added.
            let today = !drop_with_older && table != "session_state";
            let want = days - 1 + i64::from(today);
            assert_eq!(
                count(table),
                want,
                "{table}, dropped by the older build: {drop_with_older}"
            );
        }
        let kept = |sql: &str| -> i64 {
            let reader = Reader::open(&dir.path().join("store.sqlite"), MIGRATIONS).expect("r");
            reader
                .connection()
                .query_row(sql, [], |row| row.get(0))
                .expect(sql)
        };
        assert_eq!(
            kept("SELECT count(*) FROM hour_sum WHERE day < (SELECT min(day) FROM command_day)"),
            0,
            "no summary outlives its day"
        );
    }
}

/// A run given `--filter` or `--case` is narrowed: its buckets stand apart, so a page that hides
/// narrowed runs leaves them out, and each starter is told without them and with them.
#[test]
fn a_narrowed_run_is_summed_apart_and_each_starter_is_told_without_and_with_it() {
    let dir = tempfile::tempdir().expect("temp");
    let mut ours = store(dir.path());
    let at = midnight() + 10 * HOUR;
    let full = command("full", at);
    let mut narrowed = command("narrowed", at + MINUTE);
    narrowed.filter = Some("--filter api".into());
    keep(&mut ours, &full);
    keep(&mut ours, &narrowed);
    let read = read(dir.path());
    let runs = |list: &[crate::commands::Bucket]| -> Vec<(bool, u64)> {
        list.iter().map(|b| (b.narrowed, b.sums.runs)).collect()
    };
    assert_eq!(runs(&read.hours), [(false, 1), (true, 1)]);
    assert_eq!(runs(&read.days), [(false, 1), (true, 1)]);
    let today = |narrowed: bool| {
        let found = read
            .starters
            .iter()
            .find(|s| s.days == 1 && s.narrowed == narrowed);
        found.expect("the agent today").clone()
    };
    let (without, with) = (today(false), today(true));
    assert_eq!(
        (without.runs, without.sessions, without.gap),
        (1, Some(1), None)
    );
    assert_eq!((with.runs, with.sessions), (2, Some(1)));
    assert!(with.gap.is_some(), "a minute between the two");
}
