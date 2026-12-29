//! The list `fastgate improve` prints.

use super::list::{Change, List, Row};
use fastgate_analytics::insights::track;
use fastgate_analyze::{CacheBrief, MissAdvice, NoTime, Rule, WriteAdvice};
use fastgate_base::format::duration;
use fastgate_status::{ShownBy, Tracked};
use std::fmt::Write as _;

/// Each entry with its time and its suggestions under it, and what is left out. `all`: list that
/// too. `mine` is the version that is installed.
pub(super) fn text(list: &List, all: bool, mine: &str) -> String {
    let entries = comparisons(list);
    let comparisons = !entries.is_empty();
    if list.changes.is_empty() && !comparisons {
        return "no suggestions yet: they come from what the runs and gates here measure\n".into();
    }
    let (listed, aside): (Vec<&Change>, _) =
        (list.changes.iter()).partition(|change| change.left_out.is_none());
    let width = if comparisons { 10 } else { 8 };
    let mut body = match listed.is_empty() {
        _ if comparisons => format!("{:>width$}  what to change\n", "amount"),
        true => "nothing to change was found\n".to_owned(),
        false => format!("{:>width$}  what to change\n", "time"),
    };
    let mut shown = listed.clone();
    for change in &listed {
        write(&mut body, list, change, all, width);
    }
    for (brief, next) in entries {
        comparison(&mut body, brief, next, width);
    }
    if let Some((_, words)) = &list.left_out {
        let how = match all {
            true => ":",
            false => ". `fastgate improve --all` lists them",
        };
        let _ = writeln!(body, "left out: {words}{how}");
    }
    if all {
        for change in &aside {
            write(&mut body, list, change, all, width);
        }
        shown.extend(aside);
    }
    if shown.iter().any(|change| change.time_ms.is_some()) {
        body.push_str(TIMES);
    }
    if shown.iter().any(|c| c.no_time == Some(NoTime::Older)) {
        body.push_str(OLDER);
    }
    body.push_str(&not_looked(&list.rows, mine));
    body
}

fn comparisons(list: &List) -> Vec<(CacheBrief, &[String])> {
    let writes = WriteAdvice::briefs(&list.writes)
        .into_iter()
        .map(|(r, brief)| (brief, r.next.as_slice()));
    let builds = list.rebuilds.iter().map(|r| (r.brief(), r.next.as_slice()));
    let misses = MissAdvice::briefs(&list.misses)
        .into_iter()
        .map(|(r, brief)| (brief, r.group_next()));
    writes.chain(builds).chain(misses).collect()
}

fn comparison(body: &mut String, brief: CacheBrief, next: &[String], width: usize) {
    let under = width + 2;
    let amount = brief.amount.label();
    let _ = writeln!(body, "{amount:>width$}  {}", brief.title);
    let _ = writeln!(body, "{:under$}{}", "", brief.action);
    if let Some(line) = brief.other_outcome {
        let _ = writeln!(body, "{:under$}{line}", "");
    }
    let _ = writeln!(body, "{:under$}see more: {}", "", next.join(" "));
}

const TIMES: &str = "time: what the runs of the last 7 days could win by one change of the entry at most, so do not add up those of one target. `fastgate analyze` shows how it is worked out\n";

const OLDER: &str = "older: its target got slower before the last 7 days. `fastgate analyze trend <target> --since 30d` shows when\n";

fn write(body: &mut String, list: &List, change: &Change, all: bool, width: usize) {
    let under = width + 2;
    let time = time(change.time_ms, change.no_time);
    let _ = writeln!(body, "{time:>width$}  {}", change.title);
    if matches!(
        change.cause,
        Some(Rule::UnopenedRecipe | Rule::RedAndGreen | Rule::NeverReused)
    ) && let Some(msg) = &change.message
    {
        let _ = writeln!(body, "{:under$}{msg}", "");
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
        (None, Some(NoTime::Older)) => "older".to_owned(),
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
