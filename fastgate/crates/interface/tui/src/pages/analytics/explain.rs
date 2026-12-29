//! What `?` says of Analytics.

use super::tabs::compare;
use crate::analysis::{Analyzed, Says};
use crate::cx::Cx;
use crate::fmt;
use crate::model::study::View;

pub(super) const ABOUT: &str = "Where the time and the machine went. Every number is the answer \
                                of the command `fastgate analyze`, over all runs of the days in \
                                view. t turns the days, and v the tabs.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Command to verdict",
        "How long the runs took from the command to the answer, their wait in line too, added up. \
         Two runs at once count twice. A narrow window calls it Run time.",
    ),
    (
        "Core time",
        "The work of every thread added up: one thread for an hour is an hour of it.",
    ),
    (
        "Threads used",
        "How much of the granted threads' time was work. Low means that they were idle.",
    ),
    (
        "Waited in line",
        "The time before a run got its threads and its memory.",
    ),
    (
        "unknown",
        "The runs do not say it, as those of an older fastgate. A sum with unknown parts is at \
         least that large, and one that lacks more than half of them reads unknown.",
    ),
    (
        "One run",
        "The middle one of all runs: half of them took less. The usual spread leaves out the \
         lowest and the highest tenth of the runs.",
    ),
    (
        "less, more",
        "A clear difference, for time faster and slower: more than the runs of one side differ \
         among themselves. One that can be a wait may come from how busy the machine was.",
    ),
    (
        "Red and green",
        "The same command at the same commit and with no newer uncommitted file failed once and \
         passed once.",
    ),
];

/// `view`: the open tab.
pub(super) fn of(
    cx: &Cx<'_>,
    (view, command): (View, &str),
    found: Option<&Analyzed>,
) -> Vec<(String, String)> {
    let mut said = vec![
        (
            format!("The tab {}", view.name()),
            view.question().to_owned(),
        ),
        ("Its command".to_owned(), command.to_owned()),
    ];
    let Some(found) = found else {
        return said;
    };
    if let Some(export) = &cx.scope.study.export {
        said.push((
            "Export".into(),
            format!(
                "These are runs of another machine: {}. No other page knows them, so Enter copies \
                 the command here.",
                export.path.display()
            ),
        ));
    }
    if !found.skipped.is_empty() {
        let names = found.skipped.join(", ");
        let why = format!("{names}. This fastgate does not know them, so it left them out.");
        said.push(("Not read".into(), crate::clean::text(&why)));
    }
    if let Says::Summary { worth, .. } = &found.says {
        let left_out = worth.temporary.filter(|left_out| left_out.runs > 0);
        said.extend(left_out.map(|left_out| {
            let why = format!(
                "{} in folders for temporary files, with {} of {}. The sums count them, and no \
                 finding is about them.",
                fmt::count(left_out.projects as u64, "project", "projects"),
                fmt::count(left_out.runs as u64, "run", "runs"),
                fmt::took(left_out.time_ms)
            );
            ("Temporary".to_owned(), why)
        }));
    }
    if let Says::Compare { found, .. } = &found.says {
        let left_out = compare::left_out(&found.targets);
        said.extend(left_out.into_iter().map(|fact| (fact.name, fact.says)));
    }
    said
}
