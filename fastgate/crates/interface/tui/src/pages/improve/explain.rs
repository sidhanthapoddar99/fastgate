//! What `?` says of Improve.

use super::rows;
use crate::cx::{Cx, Gap};
use crate::fmt;

pub(super) const ABOUT: &str = "What to change first. The findings of `fastgate analyze` and the \
                                suggestions of `fastgate improve` stand in one list, over the \
                                last 7 days, whatever days the other pages show.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Wins",
        "How much of the time from command to verdict a change can win back, added up over the \
         runs of the last 7 days. For a build folder it is the room that it gives back once.",
    ),
    (
        "One target",
        "Suggestions about one target share one time, so do not add them up.",
    ),
    ("measured", "So much time went there."),
    (
        "at most",
        "No change to what it names wins more. A faster or a split target wins a part of it.",
    ),
    (
        "likely",
        "Worked out from records that do not say it themselves.",
    ),
    (
        "unknown",
        "The kept runs do not say what it wins, as for one case of a target.",
    ),
    (
        "Status",
        "Where a stored suggestion stands. x sets it: in progress, fixed, dropped, then open \
         again. fastgate calls one fixed when 10 analyses in a row miss it, and not addressed \
         is one called fixed that came back. A finding of the last 7 days has none.",
    ),
];

pub(super) fn of(cx: &Cx<'_>, gap: Option<&Gap>) -> Vec<(String, String)> {
    let mut said = Vec::new();
    let mut say = |name: &str, text: String| said.push((name.to_owned(), text));
    if let Some(gap) = gap {
        say("The runs", format!("{}: {}.", fmt::UNKNOWN, gap.why()));
    }
    if let Err(gap) = cx.insights() {
        say("Stored ones", format!("{}: {}.", fmt::UNKNOWN, gap.why()));
    }
    let closed = rows::left_out(cx);
    if closed > 0 {
        let closed = fmt::count(closed as u64, "closed one", "closed ones");
        say(
            "Not here",
            format!("{closed} that no analysis finds any more. `fastgate improve` lists them."),
        );
    }
    if let Some(here) = cx.facts.here.as_deref() {
        let here = cx.facts.names.project(here);
        say(
            "Settings",
            format!("Only those of {here} are in view, so a line for them stands only with it."),
        );
    }
    said
}
