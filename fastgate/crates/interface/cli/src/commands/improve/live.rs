//! What the live view's Improve page shows: the findings of `fastgate analyze` over the days that
//! this command reads, and the time that each of its suggestions can win.

use super::{DAYS, times};
use crate::commands::analyze::live::every_finding;
use crate::frame::spec::Failure;
use fastgate_analytics::commands::Command;
use fastgate_analytics::insights::{self, track};
use fastgate_status::Tracked;
use fastgate_tui::analysis::Improved;

/// What to change in `project`, or in every one.
pub(in crate::commands) fn answer(project: Option<&str>) -> Result<Improved, Failure> {
    let mut words = vec!["--since".to_owned(), format!("{DAYS}d")];
    words.extend(match project {
        Some(project) => vec!["--project".to_owned(), project.to_owned()],
        None => vec!["--all-projects".to_owned()],
    });
    let (mut improved, runs, since_ms) = every_finding(&words)?;
    let home = fastgate_store::locate()?.path;
    let Some(reader) = fastgate_analytics::timings::open_reader_at(&home)? else {
        return Ok(improved);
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
        let times = times((&followed, current), own, since_ms)?;
        let keys = followed.into_iter().map(|entry| (of.clone(), entry.key));
        improved.wins.extend(keys.zip(times));
    }
    Ok(improved)
}
