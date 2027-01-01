//! What the live view's Improve page shows: the findings of `fastgate analyze` over the days that
//! this command reads, and the time that each of its suggestions can win.

use super::DAYS;
use crate::commands::analyze::live::every_finding;
use crate::frame::spec::Failure;
use fastgate_analytics::commands;
use fastgate_analytics::insights::{self, Current, Insight, View, track};
use fastgate_analyze::{Cost, NoTime, OfOneProject, Read, TargetCosts};
use fastgate_diag::{Diagnostic, codes::home::HOME_IO};
use fastgate_status::{Tracked, advice::configured_at};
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
    let found = View::default().read(&home, project, &configured_at);
    let found = found.map_err(|why| Diagnostic::error(&HOME_IO, why))?;
    for Current {
        project: of,
        snapshot,
        tracked,
        ..
    } in found
    {
        if tracked.is_empty() {
            continue;
        }
        let own: Vec<_> = runs.iter().filter(|run| run.project == of).collect();
        let costs = TargetCosts::of(&own);
        for entry in tracked.into_iter().map(Tracked::from) {
            let won = time(&costs, &entry, &snapshot.suggestions);
            improved.wins.insert((of.clone(), entry.key), won);
        }
    }
    Ok((improved, period))
}

/// The findings of one project among these.
pub(super) fn found(improved: &Improved) -> OfOneProject<'_> {
    OfOneProject {
        writes: &improved.writes,
        rebuilds: &improved.rebuilds,
        misses: &improved.misses,
        ram: &improved.ram,
    }
}

fn without_runs() -> Improved {
    Improved {
        read: Read::of(&[]),
        writes: Vec::new(),
        rebuilds: Vec::new(),
        misses: Vec::new(),
        ram: Vec::new(),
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

/// What a suggestion can win in milliseconds, by the rules of `fastgate analyze`.
fn time(costs: &TargetCosts<'_>, entry: &Tracked, current: &[Insight]) -> Result<u64, NoTime> {
    if entry.closed() {
        return Err(NoTime::Closed);
    }
    let found = current.iter().find(|found| track::key(found) == entry.key);
    let time = costs.can_win(&entry.key, found.and_then(insights::most_wins))?;
    u64::try_from(time.as_millis()).map_err(|_| NoTime::Unknown)
}
