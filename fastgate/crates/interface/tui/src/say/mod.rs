//! What more than one page says, in one form: a text that fits its place, a list of names, when
//! a run began, why it waited and what broke in it.

pub(crate) mod cause;
pub(crate) mod failure;
pub(crate) mod starter;
pub(crate) mod usual;

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::sum::Sum;
use crate::model::time::Time;
use crate::model::totals::Range;
use crate::pages::Told;
use crate::theme::{Role, Theme};
use crate::widgets::wrapped;
use ratatui::text::Line;

/// The first of these texts that fits, from the fullest to the shortest. The last one is cut
/// when none does.
/// `● harbor`: a project by its ID, with its dot and its short name. Every page names a project
/// through this, so its colour is the same everywhere.
pub(crate) fn project(cx: &Cx<'_>, id: &str) -> Line<'static> {
    crate::widgets::dotted(Some(cx.theme.project(id)), cx.facts.names.project(id))
}

pub(crate) fn fitting<S: AsRef<str>>(texts: &[S], cells: usize) -> String {
    let fits = texts.iter().find(|t| fmt::cells(t.as_ref()) <= cells);
    match fits.or(texts.last()) {
        Some(text) => fmt::fit(text.as_ref(), cells),
        None => String::new(),
    }
}

/// The end of a text that is too long, because the end of a path says which file it is.
pub(crate) fn tail(text: &str, width: usize) -> String {
    if fmt::cells(text) <= width {
        return text.to_owned();
    }
    let mut from = text.char_indices().map(|(at, _)| at);
    let fits = |at: &usize| fmt::cells(&text[*at..]) < width;
    from.find(fits)
        .map_or_else(String::new, |at| format!("…{}", &text[at..]))
}

/// `a`, `a and b`, `a, b and c`.
pub(crate) fn list<S: AsRef<str>>(names: &[S]) -> String {
    match names {
        [] => String::new(),
        [one] => one.as_ref().to_owned(),
        [most @ .., last] => {
            let most: Vec<&str> = most.iter().map(AsRef::as_ref).collect();
            format!("{} and {}", most.join(", "), last.as_ref())
        }
    }
}

/// A sentence's first letter as a capital.
pub(crate) fn first_up(text: &str) -> String {
    let mut signs = text.chars();
    let first = signs.next().map(|c| c.to_uppercase().to_string());
    format!("{}{}", first.unwrap_or_default(), signs.as_str())
}

/// `today`, `in the last 7 days`.
pub(crate) fn during(range: Range) -> &'static str {
    match range {
        Range::Today => "today",
        Range::Week => "in the last 7 days",
        Range::Month => "in the last 30 days",
    }
}

/// When one run began, so that two of them can be told apart however old they are: `14:27`,
/// `Fri 18:20`, `2 Dec 09:14`.
pub(crate) fn moment(time: &Time, ms: i64) -> String {
    let old = time.age(ms).is_some_and(|age| age > 6);
    match (old, time.clock(ms)) {
        (true, Some(clock)) => format!("{} {clock}", time.when(ms)),
        _ => time.when(ms),
    }
}

/// The start of a commit's ID, as Git shortens it.
pub(crate) fn commit(id: &str) -> &str {
    id.get(..7).unwrap_or(id)
}

/// `3 target runs not measured`.
pub(crate) fn unmeasured(missing: u64, room: usize) -> String {
    let n = fmt::number(missing);
    let runs = fmt::count(missing, "target run", "target runs");
    let texts = [
        format!("{runs} not measured"),
        format!("{n} not measured"),
        format!("{n} unknown"),
    ];
    fitting(&texts, room)
}

/// A sum with what it misses, or with `whole` when it misses nothing.
pub(crate) fn sum(
    t: &Theme,
    sum: &Sum,
    show: impl Fn(u64) -> String,
    room: usize,
    whole: impl FnOnce() -> String,
) -> Told {
    let missed = || Line::raw(unmeasured(sum.missing, room));
    let known = show(sum.known);
    match () {
        () if sum.unknown() => (Line::from(t.span(Role::Dim, fmt::UNKNOWN)), missed()),
        () if sum.exact() => (Line::raw(known), Line::raw(whole())),
        () => {
            let texts = [format!("at least {known}"), format!("{known}+")];
            (Line::raw(fitting(&texts, room)), missed())
        }
    }
}

/// What stands in place of a table whose part was not read.
pub(crate) fn unread(cx: &Cx<'_>, gap: &Gap) -> Vec<Line<'static>> {
    let (role, text) = match gap {
        Gap::Reading => (Role::Dim, "Reading…".to_owned()),
        Gap::Nothing(why) => {
            let start = "`fastgate run` in a project starts one.";
            (Role::Text, format!("No run is kept yet: {why}. {start}"))
        }
        Gap::Unknown(why) => (Role::Text, format!("The kept runs are unknown: {why}.")),
    };
    wrapped(cx.theme, role, &text, 76)
}

/// What a run waits for, after a time: `18s for memory`. `kind` is the queue's own word. `None`:
/// the word says nothing to a person, or a newer queue made it.
pub(crate) fn wait(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "memory" | "floor" | "cgroup" | "share-memory" | "pressure" => "for memory",
        "threads" | "share-threads" => "for threads",
        "lock" => "for a lock",
        "slot" => "for a slot",
        "runs-alone" => "to run alone",
        "behind-lock" | "behind-starved" | "behind-alone" => "in line",
        _ if kind.starts_with("disk") => "for disk",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_said_by_the_queues_own_word_for_it() {
        let said = [
            ("memory", Some("for memory")),
            ("share-memory", Some("for memory")),
            ("share-threads", Some("for threads")),
            ("runs-alone", Some("to run alone")),
            ("behind-lock", Some("in line")),
            ("disk-floor", Some("for disk")),
            ("stalled", None),
        ];
        for (kind, text) in said {
            assert_eq!(wait(kind), text, "{kind}");
        }
    }

    #[test]
    fn a_text_gives_way_to_a_shorter_one_and_is_cut_last() {
        let texts = ["3 targets unmeasured", "3 unmeasured"];
        assert_eq!(fitting(&texts, 20), "3 targets unmeasured");
        assert_eq!(fitting(&texts, 14), "3 unmeasured");
        assert_eq!(fitting(&texts, 5), "3 un…");
        assert_eq!(tail("crates/api/tests/a.rs:12", 10), "…s/a.rs:12");
    }
}
