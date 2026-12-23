use super::{failed, never_started, run, secs, unmeasured};
use crate::{By, Clock, Hours, hours, rest};
use fastgate_analytics::commands::Command;
use fastgate_analytics::local_time::{Day, Offset};
use fastgate_base::starter::Starter;

const HOUR: i64 = 60;

/// Three days in a place whose clock is two hours ahead of UTC and one hour from the third day on.
fn clock() -> Clock {
    let midnights = [-2 * HOUR, 22 * HOUR, 47 * HOUR, 71 * HOUR].map(|minute| minute * 60_000);
    let day = |(at, bounds): (usize, &[i64])| Day {
        name: format!("2026-10-2{}", at + 4),
        from_ms: bounds[0],
        until_ms: bounds[1],
    };
    Clock {
        days: midnights.windows(2).enumerate().map(day).collect(),
        offsets: [(midnights[0], 120), (47 * HOUR * 60_000, 60)]
            .map(|(from_ms, minutes)| Offset { from_ms, minutes })
            .into(),
    }
}

fn by(by: By, runs: &[Command], top: usize) -> Hours {
    let runs: Vec<&Command> = runs.iter().collect();
    hours(&runs, by, &clock(), None, top)
}

fn names(hours: &Hours) -> Vec<(&str, usize)> {
    let row = |row: &'_ crate::Row| row.runs;
    (hours.rows.iter())
        .map(|r| (r.what.name.as_deref().unwrap_or("unknown"), row(r)))
        .collect()
}

#[test]
fn days_and_hours_are_those_of_the_local_clock_in_their_order() {
    let runs = [
        run("a", 0),
        run("b", 21 * HOUR + 59),
        run("c", 22 * HOUR),
        run("d", 48 * HOUR),
        run("e", 46 * HOUR),
    ];
    let days = [("2026-10-24", 2), ("2026-10-25", 2), ("2026-10-26", 1)];
    assert_eq!(names(&by(By::Day, &runs, 10)), days);
    let last = by(By::Day, &runs, 2);
    assert_eq!((names(&last), last.in_all), (days[1..].to_vec(), 3));
    // 48 hours after midnight UTC the clock was set back, so it is one and not two.
    let hours = [("00:00", 2), ("01:00", 1), ("02:00", 1), ("23:00", 1)];
    assert_eq!(names(&by(By::Hour, &runs, 24)), hours);
}

#[test]
fn a_row_has_the_same_sums_as_the_whole_and_says_what_it_lacks() {
    let mut runs = vec![run("a", 0), failed(run("b", 1), "login", "boom")];
    runs.push(unmeasured(run("c", 2)));
    runs[0].targets[0].writes = Ok((4096, "blocks".into()));
    runs[1].targets.push(never_started("web"));
    for run in &mut runs[1..] {
        run.worktree = "/code/shop/fix".into();
    }
    let found = by(By::Worktree, &runs, 10);
    let [fix, main] = &found.rows[..] else {
        panic!("{:?}", found.rows)
    };
    assert_eq!((fix.runs, fix.failed, main.failed), (2, 1, 0));
    assert_eq!(fix.cost.wall.whole(), Some(secs(200)));
    assert_eq!(found.cost.wall.whole(), Some(secs(300)));
    assert_eq!(rest(&fix.stages).total(), Some(secs(10)));
    let unknown = fix.stages.last().expect("a stage");
    assert_eq!(
        (unknown.stage, unknown.time.total()),
        ("unknown", Some(secs(100)))
    );
    assert_eq!(main.written.whole(), Some(4096));
    // The target that never started wrote nothing, and the two others do not say.
    assert_eq!((fix.written.recorded(), fix.written.unknown()), (1, 2));
    let shares = [fix, main].map(|row| row.share.expect("some time"));
    assert!((shares[0] - 2.0 / 3.0).abs() < 1e-9 && (shares[0] + shares[1] - 1.0).abs() < 1e-9);

    let one = by(By::Worktree, &runs, 1);
    assert_eq!((names(&one), one.in_all), (vec![("/code/shop/fix", 2)], 2));
    // An export hides where a worktree was.
    runs[0].worktree = String::new();
    assert_eq!(by(By::Worktree, &runs, 10).rows[1].what.name, None);
}

#[test]
fn only_the_sessions_of_an_agent_stand_apart() {
    let started = |id: &str, by: Starter| Command {
        started_by: by,
        ..run(id, 0)
    };
    let agent = |session: Option<&str>| Starter::Agent {
        name: "Claude Code".into(),
        session: session.map(str::to_owned),
    };
    let runs = [
        started("a", agent(Some("one"))),
        started("b", agent(Some("one"))),
        started("c", agent(Some("two"))),
        started("d", agent(None)),
        started("e", Starter::Person),
    ];
    let starters = by(By::Starter, &runs, 10);
    assert_eq!(names(&starters), [("Claude Code", 4), ("person", 1)]);
    assert!(starters.rows.iter().all(|row| row.what.session.is_none()));
    let found = by(By::Session, &runs, 10);
    let mut sessions: Vec<_> = (found.rows.iter())
        .map(|row| (row.what.session.as_deref(), row.runs))
        .collect();
    sessions.sort_unstable();
    assert_eq!(
        sessions,
        [(None, 1), (None, 1), (Some("one"), 2), (Some("two"), 1)]
    );
}

#[test]
fn by_target_the_rows_are_those_of_the_summary() {
    let runs = [run("a", 0), run("b", 1)];
    let found = by(By::Target, &runs, 10);
    let runs: Vec<&Command> = runs.iter().collect();
    let summary = crate::summary(&runs, &crate::Filter::default(), 10);
    assert_eq!((found.rows.len(), found.in_all), (0, 1));
    assert_eq!(found.targets, summary.targets);
}
