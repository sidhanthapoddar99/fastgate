//! What `?` says of the selected cause, and the page's own words.

use super::row::{Row, Stands};
use crate::cx::Cx;
use crate::say;
use fastgate_status::{CAUSES, CauseState};

pub(super) const ABOUT: &str = "Equal failures of every kept run stand here as one cause, with \
    when it was first and last met. What fails now stands first, whatever the time range.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "failing",
        "In some worktree no full run has passed since it failed there. A run of only some tests \
         does not settle it, because fastgate does not compare which tests they were.",
    ),
    (
        "not run",
        "The same for work that could not start, such as a missing program.",
    ),
    (
        "sometimes",
        "It passes now, and it has come back after a pass before. A fault that was mended and made \
         again looks the same.",
    ),
    ("passes now", "The same work passed after the last failure."),
    (
        "gone",
        "Every worktree it was met in was deleted, so nothing can say.",
    ),
    (
        "Since",
        "When it was first met. `new` means today for the first time.",
    ),
    (
        super::table::RUNS,
        "The kept runs that met it since it was first met, not only those of the time range.",
    ),
    (
        "Kind",
        "How it failed, in a word: an assertion, a panic, an exit code, a time out, or failed when \
         the run said no more.",
    ),
    (
        "Test",
        "The short name of the test it was met in. A cause of no test shows what went wrong, dim.",
    ),
    ("Last", "When it was met last."),
    (
        "Failed runs",
        "Runs that ended with a failure, of all that ended. A run that you stopped does not count.",
    ),
];

const YOUNG: &str = "fastgate had counted for less than a day, so it cannot say that this is new.";
const FLOOR: &str =
    "At least. One run can meet the fault in several checks, and which of them did is not kept.";

/// That the document lists the newest causes alone.
pub(super) fn cut() -> (String, String) {
    let why = format!(
        "Only the {CAUSES} causes that were met last are listed, for all projects together."
    );
    ("The list".to_owned(), why)
}

pub(super) fn explain(cx: &Cx<'_>, row: &Row, capped: bool) -> Vec<(String, String)> {
    let first_today = cx.facts.time.age(row.cause.earliest().first_ms) == Some(0);
    let (list, cut) = cut();
    // Each thing that the page could not say, with the reason.
    let gaps = [
        (first_today && !row.fresh, "Since", YOUNG),
        (!row.cause.runs().1, super::table::RUNS, FLOOR),
        (
            say::cause::line(&row.cause.newest().cause).is_none(),
            "Why",
            "The run kept no words for it. Its log may say more.",
        ),
        (capped, &list, &cut),
    ];
    let gaps = gaps.into_iter().filter(|(so, ..)| *so);
    let gaps = gaps.map(|(_, name, why)| (name.to_owned(), why.to_owned()));
    let why = why(cx, row).map(|why| ("Now".to_owned(), why));
    why.into_iter().chain(gaps).collect()
}

/// The worktrees that its state comes from. The words of the page explain the other states.
fn why(cx: &Cx<'_>, row: &Row) -> Option<String> {
    let fails = row.places.iter().filter(|p| p.stands == Stands::Fails);
    let names = fails.map(|p| cx.facts.names.worktree(&p.at.worktree));
    let place = say::list(&names.collect::<Vec<_>>());
    match row.cause.now() {
        CauseState::Failing => Some(format!(
            "No full run has passed in {place} since it failed there."
        )),
        CauseState::NotRun => Some(format!(
            "The work could not start in {place}, and has not passed there since."
        )),
        _ => None,
    }
}
