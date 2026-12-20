//! The time of one run against the usual one, in the same words wherever both are named. The wait
//! in line is in neither, so the words add it to the usual time.

use crate::fmt;
use crate::model::runs::{run_waited, run_worked};
use crate::model::speed::{Change, change};
use crate::say::fitting;
use crate::widgets::details::Pace;
use fastgate_status::CommandRun;
use fastgate_status::outcome;

/// How its time compares. A run that was stopped is neither slow nor fast.
fn compared(run: &CommandRun, usual: Option<u64>) -> Change {
    let worked = run_worked(run).filter(|_| run.result != outcome::INTERRUPTED);
    change(worked, usual)
}

/// Longer by a quarter and a second, which a person should look at.
pub(crate) fn marked(run: &CommandRun, usual: Option<u64>) -> bool {
    compared(run, usual).stands_out()
}

/// `41s more`, `600ms less`. `None` when they are about the same or one is not known.
fn apart(run: &CommandRun, usual: Option<u64>) -> Option<String> {
    let (by, word) = match compared(run, usual) {
        Change::Slower { by, .. } => (by, "more"),
        Change::Faster { by, .. } => (by, "less"),
        Change::Little { slower, by, .. } => (by, if slower { "more" } else { "less" }),
        Change::Same | Change::Unknown => return None,
    };
    Some(format!("{} {word}", fmt::took(by)))
}

/// The usual time, then the wait that this run had on top of it: `2m 44s + 18s wait`. A wait
/// under a second is left out when it is a small part of the run.
fn expected(run: &CommandRun, usual_ms: u64) -> String {
    let usual = fmt::took(usual_ms);
    match run_waited(run) {
        None => format!("{usual} without a wait"),
        Some(ms) if ms >= 1_000 || ms > 0 && ms >= run.whole_ms / 20 => {
            format!("{usual} + {} wait", fmt::took(ms))
        }
        Some(_) => usual,
    }
}

/// `41s more than the usual 2m 11s + 18s wait`.
pub(crate) fn against(run: &CommandRun, usual: Option<u64>) -> String {
    let Some(usual_ms) = usual else {
        return "no usual time yet".into();
    };
    let expected = expected(run, usual_ms);
    match (apart(run, usual), compared(run, usual)) {
        (Some(apart), _) => format!("{apart} than the usual {expected}"),
        (None, Change::Same) => format!("about the usual {expected}"),
        (None, _) => format!("usual {expected}"),
    }
}

/// [`against`] with its pace, which gives it its colour and sign. Slower is what the list of
/// runs marks, so the two never disagree.
pub(crate) fn paced(run: &CommandRun, usual: Option<u64>) -> (Pace, String) {
    let change = compared(run, usual);
    let pace = match change {
        _ if change.stands_out() => Pace::Slower,
        Change::Faster { .. } => Pace::Faster,
        _ => Pace::Even,
    };
    (pace, against(run, usual))
}

/// The same for a place of this many cells: `usual 2m 11s + 18s wait, 41s more`.
pub(crate) fn brief(run: &CommandRun, usual: Option<u64>, cells: usize) -> String {
    let Some(usual_ms) = usual else {
        return fitting(&["no usual time yet"], cells);
    };
    let expected = format!("usual {}", expected(run, usual_ms));
    let apart = apart(run, usual).map_or_else(String::new, |apart| format!(", {apart}"));
    let least = format!("usual {}", fmt::took(usual_ms));
    fitting(&[format!("{expected}{apart}"), expected, least], cells)
}
