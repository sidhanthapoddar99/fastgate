//! What `?` says of Improve, its line above the table, and what stands there when there is
//! nothing to suggest.

use super::rules::{Evidence, Suggestion, WEEK};
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::totals::outcomes;

pub(super) const ABOUT: &str = "What to change first. Everything here is worked out from the last \
                                7 days of runs, whatever days the other pages show.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Time a day",
        "Up to so much less time in its target on an average day of the last 7. A run of several \
         targets gets shorter by less.",
    ),
    (
        "full run",
        "A run of the whole target that passed. Runs of one test and failed ones save nothing here.",
    ),
    (
        "~",
        "An estimate. Two savings can be the same seconds, so they do not add up.",
    ),
    (
        "Disk a day",
        "So much less written on an average day. With once it is the room that a folder gives back.",
    ),
    (
        "Seen",
        "How often the project's analysis found it and since when, or the runs Speed measured it \
         over.",
    ),
    (
        "Status",
        "Where a stored suggestion stands. x sets it: in progress, fixed, dropped, then open \
         again. fastgate calls one fixed when 10 analyses in a row miss it, and not addressed \
         is one called fixed that came back. One this page works out from the week has none.",
    ),
    ("strong", "Measured on this target itself."),
    (
        "fair",
        "Guessed from how the project's other targets do. Try it first.",
    ),
    (
        "Reuse a pass",
        "When nothing that a target declares as its input changed, its last pass counts again.",
    ),
];

/// The line above the table: what the numbers are, and whose suggestions are not among them.
pub(super) fn intro(missing: &Result<Vec<String>, Gap>, rows: bool) -> Option<String> {
    let estimate = "~ marks an estimate. Savings overlap, so they do not add up.";
    let names = missing.as_deref().unwrap_or_default();
    let lack = match names {
        [] => String::new(),
        [one] => format!(" {one} was not analysed yet."),
        more => format!(" {} projects were not analysed yet.", more.len()),
    };
    rows.then(|| format!("{estimate}{lack}"))
}

pub(super) fn of(
    cx: &Cx<'_>,
    s: Option<&Suggestion>,
    missing: &Result<Vec<String>, Gap>,
) -> Vec<(String, String)> {
    let mut said = s.map(of_row).unwrap_or_default();
    let mut say = |name: &str, text: String| said.push((name.to_owned(), text));
    match missing {
        Err(why) => say(
            "Stored ones",
            format!(
                "{}: {}. Those that this page works out itself are here.",
                fmt::UNKNOWN,
                why.why()
            ),
        ),
        Ok(names) if !names.is_empty() => say(
            "Not analysed",
            format!(
                "{}. A project is analysed when a run of it ends.",
                names.join(", ")
            ),
        ),
        Ok(_) => {}
    }
    if let Some(text) = left_out(cx) {
        say("Time on runs", text);
    }
    if let Some(here) = cx.facts.here.as_deref() {
        say(
            "Settings",
            format!(
                "Only those of {} are in view, so a config line is suggested only for it.",
                cx.facts.names.project(here)
            ),
        );
    }
    said
}

/// How the numbers of the selected row came about, and how much they prove.
fn of_row(s: &Suggestion) -> Vec<(String, String)> {
    let mut said = Vec::new();
    let mut say = |name: &str, text: &str| said.push((name.to_owned(), text.to_owned()));
    if let Some(worked) = &s.worked {
        say("Worked out", worked);
    }
    if s.saves.time.or(s.saves.bytes).or(s.saves.once).is_none() {
        let text = "Nothing that was measured says how much this would save.";
        say("Saving", text);
    }
    let evidence = match s.evidence {
        Evidence::Strong => "Strong: it was measured on this target itself.",
        Evidence::Fair => "Fair: it is a guess from how the project's other targets do.",
    };
    say("Evidence", evidence);
    said
}

/// The runs of the week that are in no time of the page.
fn left_out(cx: &Cx<'_>) -> Option<String> {
    let project = cx.scope.project.as_deref();
    let went = outcomes(cx.commands().ok()?, project, WEEK.window());
    let stopped =
        (went.interrupted > 0).then(|| fmt::count(went.interrupted, "stopped run", "stopped runs"));
    let not_run = (went.not_run > 0).then(|| {
        let runs = fmt::count(went.not_run, "run", "runs");
        format!("{runs} that could not run")
    });
    let parts: Vec<String> = stopped.into_iter().chain(not_run).collect();
    let text = crate::say::list(&parts);
    (!parts.is_empty()).then(|| format!("Without {text}, because they came to no result."))
}
