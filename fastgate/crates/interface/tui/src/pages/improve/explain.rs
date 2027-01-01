//! What `?` says of Improve.

use crate::cx::{Cx, Gap};
use crate::fmt;

pub(super) const ABOUT: &str = "What to change first, the open warnings before all. The findings of `fastgate analyze` and the \
                                suggestions of `fastgate improve` stand in one list, over the \
                                last 7 days, whatever days the other pages show.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Wins",
        "How much of the time from command to verdict a change can win back, added up over the \
         runs of the last 7 days. For a build folder it is the room that it gives back once.",
    ),
    (
        "One row",
        "One check and one cause are one row, with the most that one change of it wins. The \
         details name each way to do it, and Tab goes to the next one.",
    ),
    ("measured", "So much time went there."),
    (
        "at most",
        "No change to what it names wins more. A faster or a split check wins a part of it.",
    ),
    (
        "likely",
        "Worked out from records that do not say it themselves.",
    ),
    (
        "left out",
        "What the last gate did not find any more, and what has no measured gain, such as one \
         case of a check. l shows them. One that a person marked stays in the list.",
    ),
    (
        "warning",
        "Serious enough that every run and gate shows it too, until it is repaired or ignored. \
         Its amount is what it cost when it was seen last.",
    ),
    (
        "ignored",
        "Somebody set it aside, so no run shows it. The details say who, when and why. It opens \
         again when it costs twice as much. W shows all, the warnings alone, or what is ignored.",
    ),
    (
        "Status",
        "Where a stored entry stands. x sets it: in progress, fixed, ignored, which asks for a \
         reason, then open again. fastgate calls one fixed when 10 analyses in a row miss it, \
         and not addressed is one called fixed that came back. A finding of the last 7 days has \
         none.",
    ),
    (
        "▸ ! ✓ –",
        "In progress, not addressed, fixed, and gone. One that is not started has no sign.",
    ),
];

pub(super) fn of(
    cx: &Cx<'_>,
    gap: Option<&Gap>,
    left_out: Option<&(usize, String)>,
) -> Vec<(String, String)> {
    let mut said = Vec::new();
    let mut say = |name: &str, text: String| said.push((name.to_owned(), text));
    if let Some(gap) = gap {
        say("The runs", format!("{}: {}.", fmt::UNKNOWN, gap.why()));
    }
    if let Err(gap) = cx.insights() {
        say("Stored ones", format!("{}: {}.", fmt::UNKNOWN, gap.why()));
    }
    if let Some((_, why)) = left_out {
        say(
            "Left out now",
            format!("{why}. `fastgate improve --all` lists them too."),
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
