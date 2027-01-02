//! The list `fastgate improve` prints.

use super::list::{Change, List, Row};
use crate::warnings;
use fastgate_analytics::insights::track;
use fastgate_analyze::{CacheBrief, MissAdvice, NoTime, Rule, WriteAdvice};
use fastgate_base::format::duration;
use fastgate_diag::level::Level;
use fastgate_status::{ShownBy, Tracked};
use std::fmt::Write as _;

/// The open warnings, then each other entry with its time and its suggestions under it, and what is
/// left out. `all`: list that too. `mine` is the version that is installed.
pub(super) fn text(list: &List, all: bool, mine: &str) -> String {
    let mut body = String::new();
    for line in warnings::lines(&list.warnings) {
        let _ = writeln!(body, "{line}");
    }
    suggestions(&mut body, list, all, mine);
    set_aside(&mut body, list, all);
    body
}

fn suggestions(body: &mut String, list: &List, all: bool, mine: &str) {
    let entries = comparisons(list);
    let comparisons = !entries.is_empty();
    if list.changes.is_empty() && !comparisons {
        if list.warnings.is_empty() {
            body.push_str(NONE_YET);
        }
        return;
    }
    let (listed, aside): (Vec<&Change>, _) =
        (list.changes.iter()).partition(|change| change.left_out.is_none());
    let width = if comparisons { 10 } else { 8 };
    match listed.is_empty() {
        _ if comparisons => drop(writeln!(body, "{:>width$}  what to change", "amount")),
        true => body.push_str("nothing to change was found\n"),
        false => drop(writeln!(body, "{:>width$}  what to change", "time")),
    }
    let mut timed = false;
    for change in listed {
        timed |= change.time_ms.is_some();
        write(body, list, change, all, width);
    }
    for entry in entries {
        comparison(body, entry, width);
    }
    if let Some((_, words)) = &list.left_out {
        let how = match all {
            true => ":",
            false => ". `fastgate improve --all` lists them",
        };
        let _ = writeln!(body, "left out: {words}{how}");
    }
    if all {
        for change in aside {
            timed |= change.time_ms.is_some();
            write(body, list, change, all, width);
        }
    }
    if timed {
        body.push_str(TIMES);
    }
    body.push_str(&not_looked(&list.rows, mine));
}

const NONE_YET: &str = "no suggestions yet: they come from what the runs here measure\n";

/// What somebody ignores and the warnings that are over: how many there are, or with `all` each.
fn set_aside(body: &mut String, list: &List, all: bool) {
    let rows = || list.rows.iter().map(|row| &row.tracked);
    let ignored: Vec<_> = rows().filter_map(warnings::ignored).collect();
    let over = |one: &&Tracked| one.told.is_some() && !one.is_ignored() && !one.warns();
    let over = rows().filter(|one| over(one) && one.level == Level::Warning);
    let over = over.map(|one| {
        let about = one.subject().unwrap_or_default();
        let status = if one.closed() { &one.status } else { "over" };
        format!("{status} {}  {}  {about}", one.code(), one.id)
    });
    let over: Vec<_> = over.collect();
    if all {
        for line in ignored.iter().chain(&over) {
            let _ = writeln!(body, "{line}");
        }
        return;
    }
    let counts = [(ignored.len(), "ignored"), (over.len(), "closed")];
    let counts = counts.iter().filter(|(n, _)| *n > 0);
    let counts: Vec<_> = counts.map(|(n, word)| format!("{n} {word}")).collect();
    if !counts.is_empty() {
        let counts = counts.join(", ");
        let _ = writeln!(body, "{counts}. `fastgate improve --all` lists them");
    }
}

/// A finding of the recorded runs that is no warning, with its entry and the command that shows
/// more.
struct Compared<'a> {
    brief: CacheBrief,
    entry: Option<&'a Tracked>,
    next: &'a [String],
}

/// Those that somebody still has to follow.
fn comparisons(list: &List) -> Vec<Compared<'_>> {
    let writes = WriteAdvice::briefs(&list.writes).into_iter();
    let writes = writes.map(|(row, brief)| (row.key(), brief, row.next.as_slice()));
    let builds = list.rebuilds.iter();
    let builds = builds.map(|row| (row.key(), row.brief(), row.next.as_slice()));
    let misses = MissAdvice::briefs(&list.misses).into_iter();
    let misses = misses.map(|(row, brief)| (row.key(), brief, row.group_next()));
    let ram = list.ram.iter();
    let ram = ram.map(|row| (row.key(), row.brief(), row.next.as_slice()));
    let all = writes.chain(builds).chain(misses).chain(ram);
    let compared = all.map(|(key, brief, next)| Compared {
        entry: list.entry(&key),
        brief,
        next,
    });
    let asks = |entry: &Tracked| entry.level == Level::Suggestion && !entry.closed();
    compared.filter(|one| one.entry.is_none_or(asks)).collect()
}

fn comparison(body: &mut String, Compared { brief, entry, next }: Compared<'_>, width: usize) {
    let under = width + 2;
    let amount = brief.amount.label();
    let _ = writeln!(body, "{amount:>width$}  {}", brief.title);
    let _ = writeln!(body, "{:under$}{}", "", brief.action);
    if let Some(line) = brief.other_outcome {
        let _ = writeln!(body, "{:under$}{line}", "");
    }
    if let Some(entry) = entry {
        let _ = writeln!(body, "{:under$}{}  {}", "", entry.id, entry.status);
    }
    let _ = writeln!(body, "{:under$}see more: {}", "", next.join(" "));
}

const TIMES: &str = "time: what the runs of the last 7 days could win by one change of the entry at most, so do not add up those of one target. `fastgate analyze` shows how it is worked out\n";

fn write(body: &mut String, list: &List, change: &Change, all: bool, width: usize) {
    let under = width + 2;
    let time = time(change.time_ms, change.no_time);
    let _ = writeln!(body, "{time:>width$}  {}", change.title);
    if matches!(
        change.cause,
        None | Some(
            Rule::UnopenedRecipe
                | Rule::NeverCounts
                | Rule::RedAndGreen
                | Rule::NeverReused
                | Rule::FewThreads
        )
    ) && let Some(msg) = &change.message
    {
        for line in msg.lines() {
            let _ = writeln!(body, "{:under$}{line}", "");
        }
    }
    if let Some(next) = &change.next {
        let _ = writeln!(body, "{:under$}see more: {}", "", next.join(" "));
    }
    // What is left out of an entry that is in the list is left out here too.
    let others = change.others.iter().filter(|_| all);
    let rows = change.suggestions.iter().chain(others);
    for row in rows.filter_map(|id| list.row(id)) {
        suggestion(body, row, under);
    }
}

fn time(time_ms: Option<u64>, no_time: Option<NoTime>) -> String {
    match (time_ms, no_time) {
        (Some(time), _) => duration(time),
        (None, Some(NoTime::Closed)) => "-".to_owned(),
        (None, Some(NoTime::Unknown) | None) => "unknown".to_owned(),
    }
}

/// What it asks for behind its id and its status, its history, and the command that shows more.
fn suggestion(body: &mut String, row: &Row, under: usize) {
    let deeper = under + 10;
    let tracked = &row.tracked;
    let _ = writeln!(
        body,
        "{:under$}{:<8}  {:<13}  {}{}",
        "",
        tracked.id,
        tracked.status,
        row.to_do,
        gone(tracked)
    );
    let times = if tracked.seen == 1 { "time" } else { "times" };
    let [first, last] = [&tracked.first, &tracked.last].map(|by| named(by.as_ref()));
    let _ = writeln!(
        body,
        "{:deeper$}seen {} {times}, first by {first}, last by {last}",
        "", tracked.seen
    );
    if let Some(next) = row.next.as_ref().filter(|next| !next.is_empty()) {
        let _ = writeln!(body, "{:deeper$}see more: {}", "", next.join(" "));
    }
}

/// The version and the ID of a run.
fn named(by: Option<&ShownBy>) -> String {
    match by {
        Some(by) => match &by.short_id {
            Some(id) => format!("{} in run {id}", by.fastgate),
            None => format!("{} in a run that is not kept", by.fastgate),
        },
        None => "an unknown run".into(),
    }
}

/// Which version no longer finds one that is gone.
fn gone(tracked: &Tracked) -> String {
    let version = tracked.set.as_ref().and_then(|set| set.fastgate.as_ref());
    match version.filter(|_| tracked.status == track::GONE) {
        Some(version) => format!(" (fastgate {version} does not find it any more)"),
        None => String::new(),
    }
}

/// Says that the installed version has not looked yet, when all the open ones are of others.
fn not_looked(rows: &[Row], mine: &str) -> String {
    let open = || rows.iter().filter(|row| !row.tracked.closed());
    let mut found = open().filter_map(|row| row.tracked.last.as_ref());
    match open().count() == 0 || found.any(|by| by.fastgate == mine) {
        true => String::new(),
        false => format!("fastgate {mine} looks when the next run ends\n"),
    }
}

#[cfg(test)]
mod tests;
