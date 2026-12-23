//! The window of the list of runs as the store would read it, cut from a story's runs, so the
//! stage answers the Runs page as the reader does.

use crate::model::runs::{outcome, run_ended, run_written};
use fastgate_status::{CommandRun, Part, RunWindow, RunsAnchor, RunsAsk, RunsBy, Status};
use std::cmp::Ordering;

/// `doc` with the window `ask` names of `whole`'s runs, or with none when nothing asks.
pub(super) fn windowed(mut doc: Status, whole: &Status, ask: Option<&RunsAsk>) -> Status {
    doc.runs_window = ask.map(|ask| Part::Read(window(whole, ask)));
    doc
}

fn window(whole: &Status, ask: &RunsAsk) -> RunWindow {
    let runs = whole
        .commands
        .as_ref()
        .and_then(Part::read)
        .map(|c| c.runs.clone())
        .unwrap_or_default();
    let listed: Vec<CommandRun> = runs
        .into_iter()
        .filter(|r| ask.project.as_ref().is_none_or(|p| &r.project == p))
        .filter(|r| run_ended(r) >= ask.since_ms)
        .filter(|r| ask.narrowed || r.filter.is_none())
        .filter(|r| !ask.without.contains(&r.project))
        .collect();
    let all = listed.len() as u64;
    let mut list: Vec<CommandRun> = listed
        .into_iter()
        .filter(|r| {
            ask.find
                .iter()
                .all(|(word, trees)| found(r, word) || trees.contains(&r.worktree))
        })
        .collect();
    list.sort_by(|a, b| order(ask, a, b));
    let at = match &ask.anchor {
        RunsAnchor::Top => 0,
        RunsAnchor::Bottom => list.len().saturating_sub(1),
        RunsAnchor::Run(id) => list.iter().position(|r| &r.id == id).unwrap_or(0),
    };
    let side = ask.around;
    let from = at
        .saturating_sub(side)
        .min(list.len().saturating_sub(2 * side + 1));
    let to = (from + 2 * side + 1).min(list.len());
    RunWindow {
        asked: ask.clone(),
        total: list.len() as u64,
        all,
        offset: from as u64,
        runs: list[from..to].to_vec(),
    }
}

fn found(r: &CommandRun, word: &str) -> bool {
    let (_, result, _) = outcome(&r.result);
    let mut text = vec![
        r.project.as_str(),
        &r.command,
        &r.worktree,
        result,
        r.started_by.label(),
    ];
    text.extend(r.commit.as_deref());
    text.extend(r.filter.as_deref());
    text.extend(r.targets.iter().map(|t| t.target.as_str()));
    text.join(" ").to_lowercase().contains(word)
}

/// As the store orders them: an unknown value last both ways, then newest first, then by ID.
fn order(ask: &RunsAsk, a: &CommandRun, b: &CommandRun) -> Ordering {
    let value = |r: &CommandRun| -> Option<i128> {
        match ask.by {
            RunsBy::Started => Some(i128::from(r.started_ms)),
            RunsBy::Whole => Some(i128::from(r.whole_ms)),
            RunsBy::Wrote => {
                let w = run_written(r);
                (!r.targets.is_empty() && !w.unknown()).then_some(i128::from(w.known))
            }
            RunsBy::Project => None,
        }
    };
    let by_value = match ask.by {
        RunsBy::Project => match ask.largest_first {
            true => b.project.cmp(&a.project),
            false => a.project.cmp(&b.project),
        },
        _ => match (value(a), value(b)) {
            (None, None) => Ordering::Equal,
            (None, _) => Ordering::Greater,
            (_, None) => Ordering::Less,
            (Some(x), Some(y)) if ask.largest_first => y.cmp(&x),
            (Some(x), Some(y)) => x.cmp(&y),
        },
    };
    by_value
        .then_with(|| b.started_ms.cmp(&a.started_ms))
        .then_with(|| a.id.cmp(&b.id))
}
