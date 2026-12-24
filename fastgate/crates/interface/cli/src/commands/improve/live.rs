//! What the live view's Improve page shows: the findings of `fastgate analyze` over the days that
//! this command reads, and the time that each of its suggestions can win.

use super::DAYS;
use crate::commands::analyze::live::every_finding;
use crate::frame::spec::Failure;
use fastgate_analytics::commands::{self, Command};
use fastgate_analytics::insights::{self, Insight, track};
use fastgate_analytics::local_time;
use fastgate_analyze::{Cost, NoTime, Read, TargetCosts};
use fastgate_status::Tracked;
use fastgate_tui::analysis::{Improved, Period, Worth};
use std::collections::BTreeMap;

/// What to change in `project`, or in every one.
pub(in crate::commands) fn answer(project: Option<&str>) -> Result<Improved, Failure> {
    read(project).map(|(improved, _)| improved)
}

/// The same with the period of its runs.
pub(super) fn read(project: Option<&str>) -> Result<(Improved, Period), Failure> {
    let home = fastgate_store::locate()?.path;
    let reader = fastgate_analytics::timings::open_reader_at(&home)?;
    let mut words = vec!["--since".to_owned(), format!("{DAYS}d")];
    words.extend(match project {
        Some(project) => vec!["--project".to_owned(), project.to_owned()],
        None => vec!["--all-projects".to_owned()],
    });
    let kept = reader.as_ref().map(commands::projects).transpose()?;
    let kept = kept.unwrap_or_default();
    // A project's suggestions outlive its runs, and one that never ran has none of either.
    let ran = project.is_none_or(|project| kept.iter().any(|kept| kept == project));
    let (mut improved, runs, period) = match ran {
        true => every_finding(&words)?,
        false => (without_runs(), Vec::new(), until_now()),
    };
    let Some(reader) = reader else {
        return Ok((improved, period));
    };
    // Without them only the time of a suggestion about one test is unknown.
    let found = insights::read_projects(&home).unwrap_or_default();
    for (of, followed) in track::read_all(&reader)? {
        if project.is_some_and(|project| project != of) {
            continue;
        }
        let followed: Vec<Tracked> = followed.into_iter().map(Tracked::from).collect();
        let own: Vec<&Command> = runs.iter().filter(|run| run.project == of).collect();
        let current = found.iter().find(|(project, _)| *project == of);
        let current = current.map_or(&[][..], |(_, snapshot)| &snapshot.suggestions);
        let times = times((&followed, current), own, period.0)?;
        let keys = followed.into_iter().map(|entry| (of.clone(), entry.key));
        improved.wins.extend(keys.zip(times));
    }
    Ok((improved, period))
}

fn without_runs() -> Improved {
    Improved {
        read: Read::of(&[]),
        cost: Cost::default(),
        worth: Worth {
            first: Vec::new(),
            more: 0,
            temporary: None,
        },
        wins: BTreeMap::new(),
    }
}

fn until_now() -> Period {
    let now = i64::try_from(fastgate_base::time::now_ms()).unwrap_or(i64::MAX);
    let since = now.saturating_sub(DAYS * 24 * 60 * 60 * 1000);
    (since, now.saturating_add(1))
}

/// What each of a project's suggestions can win in milliseconds, by the rules of the findings of
/// `fastgate analyze`, in its `runs`, oldest first: those that started from `since_ms` on.
/// `current`: what the last gate found in the project.
fn times(
    (followed, current): (&[Tracked], &[Insight]),
    runs: Vec<&Command>,
    since_ms: i64,
) -> Result<Vec<Result<u64, NoTime>>, Failure> {
    let days = match (runs.first(), runs.last()) {
        (Some(first), Some(last)) => local_time::days(first.started_ms, last.started_ms)?,
        _ => Vec::new(),
    };
    let costs = TargetCosts::of(runs, &days);
    let time = |entry: &Tracked| {
        if entry.closed() {
            return Err(NoTime::Closed);
        }
        let first_ms = i64::try_from(entry.first_ms).unwrap_or(i64::MAX);
        let found = current.iter().find(|found| track::key(found) == entry.key);
        let split = found.and_then(insights::split_wins);
        let time = costs.can_win((&entry.key, first_ms), since_ms, split)?;
        u64::try_from(time.as_millis()).map_err(|_| NoTime::Unknown)
    };
    Ok(followed.iter().map(time).collect())
}
