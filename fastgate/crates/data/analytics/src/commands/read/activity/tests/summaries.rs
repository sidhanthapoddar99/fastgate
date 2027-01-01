//! The summaries agree however their commands arrive: one at a time, all at once when they fill
//! from the kept rows, or written by an older build in between; and a day's summaries go with it.

use super::{
    DAY, HOUR, MINUTE, NOW, agent, command, keep, measured, midnight, reader, reused, store,
    unmeasured,
};
use crate::commands::read::activity::{Activity, activity};
use crate::commands::{Command, Parts, clear};
use crate::store::{MIGRATIONS, OVERLAP_SCHEMA};
use crate::{Reader, Store};
use fastgate_base::starter::Starter;
use std::path::Path;
use std::time::{Duration, Instant};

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
            c.filter = (n % 8 == 5).then(|| "--filter api".into());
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
    activity(&reader(dir), NOW, 90)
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
        let days = 90;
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
        let mut theirs = older(dir.path());
        let store = if drop_with_older {
            &mut theirs
        } else {
            &mut ours
        };
        keep(store, &next);
        let cleared = clear(store, 90, NOW, Instant::now() + Duration::from_secs(600));
        assert!(!cleared.expect("cleared").unfinished);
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

/// The day lists of the commands read, from a store at `dir`.
fn day_lists(
    dir: &Path,
) -> (
    Vec<crate::commands::CommandDayRow>,
    Vec<crate::commands::DayRow>,
) {
    let reader = Reader::open(&dir.join("store.sqlite"), MIGRATIONS).expect("reader");
    let listing = crate::commands::Listing::all(0);
    let read = crate::commands::read(&reader, NOW, (listing, 0))
        .expect("read")
        .expect("kept");
    (read.command_days, read.days)
}

/// The day lists without the bytes that reuse kept off the disk, which an older store never held.
fn but_saved(
    (commands, mut days): (
        Vec<crate::commands::CommandDayRow>,
        Vec<crate::commands::DayRow>,
    ),
) -> (
    Vec<crate::commands::CommandDayRow>,
    Vec<crate::commands::DayRow>,
) {
    for day in &mut days {
        (day.saved_bytes, day.saved_bytes_unknown) = (0, 0);
    }
    (commands, days)
}

#[test]
fn the_day_lists_agree_kept_one_at_a_time_filled_at_once_or_folded_from_an_older_store() {
    let commands = varied();
    let one_by_one = tempfile::tempdir().expect("temp");
    let mut ours = store(one_by_one.path());
    for c in &commands {
        keep(&mut ours, c);
    }
    let older_only = tempfile::tempdir().expect("temp");
    let mut old = older(older_only.path());
    for c in &commands {
        keep(&mut old, c);
    }
    drop(old);
    let want = day_lists(one_by_one.path());
    assert!(want.1.iter().any(|d| d.saved_bytes > 0));
    let want = but_saved(want);
    let folded = day_lists(older_only.path());
    for day in &folded.1 {
        assert_eq!((day.saved_bytes, day.saved_bytes_unknown), (0, day.reused));
    }
    assert_eq!(but_saved(folded), want, "folded from every kept command");
    let (last, before) = commands.split_last().expect("commands");
    let filled = tempfile::tempdir().expect("temp");
    let mut old = older(filled.path());
    for c in before {
        keep(&mut old, c);
    }
    drop(old);
    keep(&mut store(filled.path()), last);
    assert_eq!(but_saved(day_lists(filled.path())), want, "filled at once");
    let (command_days, days) = want;
    let runs: u64 = command_days
        .iter()
        .map(|d| d.passed + d.failed + d.not_run + d.interrupted)
        .sum();
    assert_eq!(runs, commands.len() as u64);
    assert!(command_days.iter().any(|d| d.narrowed) && command_days.iter().any(|d| !d.narrowed));
    assert!(
        days.iter()
            .filter(|d| d.runs > 0)
            .all(|d| d.first_commit.is_some())
    );
    assert!(days.iter().any(|d| !d.full.is_empty()));
}

/// A stopped command's time says nothing of how a run goes, so it adds no parts, and only a pass
/// or a failure adds a whole time.
#[test]
fn a_stopped_command_adds_no_parts_and_no_whole_time_to_its_day() {
    let dir = tempfile::tempdir().expect("temp");
    let mut ours = store(dir.path());
    let at = midnight() + 10 * HOUR;
    let mut stopped = command("stopped", at + MINUTE);
    stopped.exit = 130;
    let mut unsplit = command("unsplit", at + 2 * MINUTE);
    (unsplit.exit, unsplit.parts) = (1, Err("left out".into()));
    for c in [&command("passed", at), &stopped, &unsplit] {
        keep(&mut ours, c);
    }
    let (days, _) = day_lists(dir.path());
    let [day] = days.as_slice() else {
        panic!("{days:?}")
    };
    assert_eq!((day.passed, day.failed, day.interrupted), (1, 1, 1));
    assert_eq!(
        (day.parts.tested, day.parts_unknown),
        (Duration::from_secs(4), 1)
    );
    let wholes: u64 = day.whole.iter().map(|(_, n)| n).sum();
    assert_eq!(wholes, 2);
}

/// Without narrowed runs, a session reads as if they never ran: a narrowed pass between a full
/// failure and a full pass neither ends the full streak nor shortens the full runs' gap.
#[test]
fn narrowed_runs_between_full_ones_leave_the_full_runs_figures_alone() {
    let dir = tempfile::tempdir().expect("temp");
    let mut ours = store(dir.path());
    let at = midnight() + 10 * HOUR;
    let mut failed = command("full-failed", at);
    failed.exit = 1;
    let mut narrowed = command("narrowed-passed", at + MINUTE);
    narrowed.filter = Some("--filter api".into());
    let passed = command("full-passed", at + 2 * MINUTE);
    for c in [&failed, &narrowed, &passed] {
        keep(&mut ours, c);
    }
    let read = read(dir.path());
    let today = |narrowed: bool| {
        let found = read
            .starters
            .iter()
            .find(|s| s.days == 1 && s.narrowed == narrowed);
        found.expect("the agent today").clone()
    };
    let secs = |s: &crate::commands::StarterSums| s.gap.expect("a gap").as_secs_f64();
    let (full, every) = (today(false), today(true));
    assert_eq!(
        full.to_green,
        Some(1.0),
        "the full pass ended the full failure"
    );
    assert!(
        (secs(&full) - 120.0).abs() < 3.0,
        "full runs 2 minutes apart: {}",
        secs(&full)
    );
    assert_eq!(
        every.to_green,
        Some(1.0),
        "the narrowed pass ended it among every run"
    );
    assert!(
        (secs(&every) - 60.0).abs() < 2.0,
        "every run a minute apart: {}",
        secs(&every)
    );
}

/// A view of this build opened on a store the build before wrote, before any command of this
/// build has run, reads the analytics from every kept command.
#[test]
fn a_store_the_build_before_wrote_reads_its_analytics_before_this_builds_first_command() {
    let dir = tempfile::tempdir().expect("temp");
    let mut old = older(dir.path());
    for c in varied() {
        keep(&mut old, &c);
    }
    drop(old);
    let theirs = activity(&reader(dir.path()), NOW, 90)
        .expect("read")
        .expect("read from every kept command");
    let ours = tempfile::tempdir().expect("temp");
    let mut store = store(ours.path());
    for c in varied() {
        keep(&mut store, &c);
    }
    assert_eq!(theirs, read(ours.path()));
}

/// The steps SQLite plans for `sql`.
fn plan(dir: &Path, sql: &str) -> Vec<String> {
    let reader = reader(dir);
    let mut plan = reader
        .connection()
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("plan");
    let unbound = vec![None::<String>; plan.parameter_count()];
    plan.query_map(rusqlite::params_from_iter(unbound), |row| row.get(3))
        .expect("steps")
        .collect::<Result<_, _>>()
        .expect("steps")
}

/// A write adds the queue, and a store keeps every command for 92 days, so the fold walks the
/// queue and looks each command up, never the other way round.
#[test]
fn the_queued_fold_walks_the_queue_and_never_every_kept_command() {
    let dir = tempfile::tempdir().expect("temp");
    let mut ours = store(dir.path());
    for c in &varied() {
        keep(&mut ours, c);
    }
    let source = crate::commands::sums::Source::Queued(crate::store::WRITTEN_SCHEMA);
    for sql in [
        crate::commands::sums::command::sql(source),
        crate::commands::sums::targets::targets_sql(source),
    ] {
        let steps = plan(dir.path(), &sql);
        let walks_kept = steps.iter().any(|s| s.starts_with("SCAN c"));
        assert!(!walks_kept, "{sql}\n{steps:#?}");
    }
}

/// Every started target and reused pass that the store keeps, added up by day, project, kind, target
/// and worktree.
const KEPT_ROWS: &str = "
  WITH ended AS (
    SELECT id, project, worktree,
      date((started_ms + whole_ns / 1000000) / 1000, 'unixepoch', 'localtime') AS day
    FROM command_run),
  kept AS (
    SELECT day, project, kind, target, worktree, 1 AS runs, status = 'failed' AS failed,
      0 AS reused, wall_ns, 0 AS saved_ns, 0 AS saved_unknown,
      write_bytes IS NULL AS write_unknown, cpu_ns IS NULL AS cpu_unknown,
      phases_reason IS NOT NULL AS phases_unknown
    FROM ended JOIN command_target ON command_id = id WHERE wall_ns > 0
    UNION ALL
    SELECT day, project, 'test', target, worktree, 0, 0, 1, 0, ifnull(saved_ns, 0),
      saved_ns IS NULL, 0, 0, 0
    FROM ended JOIN command_reused ON command_id = id)
  SELECT day, project, kind, target, worktree, sum(runs), sum(failed), sum(reused), sum(wall_ns),
    sum(saved_ns), sum(saved_unknown), sum(write_unknown), sum(cpu_unknown), sum(phases_unknown)
  FROM kept GROUP BY day, project, kind, target, worktree";

/// The targets' days, narrowed runs apart, add up to the rows they come from, and only a full run
/// gives a full pass.
#[test]
fn the_target_days_add_up_to_the_kept_rows_with_narrowed_runs_apart() {
    let dir = tempfile::tempdir().expect("temp");
    let mut ours = store(dir.path());
    for c in &varied() {
        keep(&mut ours, c);
    }
    let (_, days) = day_lists(dir.path());
    assert!(days.iter().any(|d| d.narrowed) && days.iter().any(|d| !d.narrowed));
    assert!(
        days.iter()
            .filter(|d| d.narrowed)
            .all(|d| d.full.is_empty())
    );
    let mut summed: std::collections::BTreeMap<(String, String, String, String, String), [u64; 9]> =
        std::collections::BTreeMap::new();
    for d in &days {
        let key = (
            d.day.clone(),
            d.project.clone(),
            d.kind.clone(),
            d.target.clone(),
            d.worktree.clone(),
        );
        let ns = |t: Duration| u64::try_from(t.as_nanos()).expect("small");
        let row = [
            d.runs,
            d.failed,
            d.reused,
            ns(d.wall),
            ns(d.saved),
            d.saved_unknown,
            d.write_unknown,
            d.cpu_unknown,
            d.phases_unknown,
        ];
        for (sum, n) in summed.entry(key).or_default().iter_mut().zip(row) {
            *sum += n;
        }
    }
    let reader = reader(dir.path());
    let mut totals = reader.connection().prepare(KEPT_ROWS).expect("totals");
    let totals: std::collections::BTreeMap<_, [u64; 9]> = totals
        .query_map([], |row| {
            let n = |at: usize| {
                row.get::<_, i64>(at)
                    .map(|n| u64::try_from(n).expect("small"))
            };
            let key: (String, String, String, String, String) = (
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            );
            Ok((
                key,
                [
                    n(5)?,
                    n(6)?,
                    n(7)?,
                    n(8)?,
                    n(9)?,
                    n(10)?,
                    n(11)?,
                    n(12)?,
                    n(13)?,
                ],
            ))
        })
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert_eq!(summed, totals);
}
