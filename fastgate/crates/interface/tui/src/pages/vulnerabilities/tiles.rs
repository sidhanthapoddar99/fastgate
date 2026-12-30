//! The key numbers: what is open, how much of it is bad, what nobody knows, and how old the
//! lists are.

use super::rows::{Counts, high};
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::pages::{Part, Tile, fitted};
use crate::say;
use crate::theme::Role;
use fastgate_status::{PackageAction, ProjectVulnerabilities, Vulnerabilities};
use ratatui::text::Line;

/// The projects in view and the lists.
struct Seen<'a> {
    projects: Vec<&'a ProjectVulnerabilities>,
    all: &'a Vulnerabilities,
}

pub(super) fn of(cx: &Cx<'_>, all: &Result<&Vulnerabilities, Gap>) -> Vec<Tile> {
    let seen = all.as_ref().map_err(Clone::clone).map(|all| Seen {
        projects: (all.projects.iter())
            .filter(|p| cx.shows(&p.project))
            .collect(),
        all,
    });
    let parts: [Part<(), Seen<'_>>; 4] = [
        ("Open findings", 30, |cx, _, seen, room| {
            open(cx, seen, room)
        }),
        ("High or worse", 24, |cx, _, seen, room| bad(cx, seen, room)),
        ("Not known", 26, |cx, _, seen, room| unknown(cx, seen, room)),
        ("Lists", 28, |cx, _, seen, room| lists(cx, seen, room)),
    ];
    fitted(cx, &[], &seen, [&parts, &parts])
}

/// The tiles of a project that was never checked, which has no numbers.
fn unchecked(cx: &Cx<'_>, room: usize) -> crate::pages::Told {
    let why = ["no project was checked", "none checked"];
    let value = Line::from(crate::widgets::dash(cx.theme));
    (value, Line::raw(say::fitting(&why, room)))
}

fn open(cx: &Cx<'_>, seen: &Seen<'_>, room: usize) -> crate::pages::Told {
    if seen.projects.is_empty() {
        return unchecked(cx, room);
    }
    let open = Counts::of(seen.projects.iter().flat_map(|p| p.open()));
    let said = Line::raw(updates(seen, room));
    (Line::raw(fmt::number(open.all() as u64)), said)
}

fn updates(seen: &Seen<'_>, room: usize) -> String {
    let steps = seen.projects.iter().flat_map(|p| &p.steps);
    let updates = steps.filter(|s| s.act == PackageAction::Update);
    let (n, ends) = updates.fold((0, 0), |(n, ends), s| (n + 1, ends + s.findings));
    if ends == 0 {
        let packages: u64 = seen.projects.iter().map(|p| p.packages).sum();
        let n = fmt::number(packages);
        return say::fitting(&[format!("in {n} packages"), format!("in {n}")], room);
    }
    let verb = if ends == 1 { "ends" } else { "end" };
    let ends = fmt::number(ends as u64);
    let updates = fmt::count(n, "update", "updates");
    let words = [
        format!("{ends} {verb} with {updates}"),
        format!("{ends} by {updates}"),
        format!("{ends} by update"),
    ];
    say::fitting(&words, room)
}

fn bad(cx: &Cx<'_>, seen: &Seen<'_>, room: usize) -> crate::pages::Told {
    if seen.projects.is_empty() {
        return unchecked(cx, room);
    }
    let findings = || seen.projects.iter().flat_map(|p| p.open());
    let n = findings().filter(|f| high(f)).count();
    let fixable = findings().filter(|f| high(f) && f.fixed.is_some()).count();
    let context = match n {
        0 => [String::new(), String::new()],
        _ => [
            format!("{fixable} have a fix"),
            format!("{fixable} fixable"),
        ],
    };
    let role = if n > 0 { Role::Bad } else { Role::Text };
    let value = Line::from(cx.theme.span(role, fmt::number(n as u64)));
    (value, Line::raw(say::fitting(&context, room)))
}

fn unknown(cx: &Cx<'_>, seen: &Seen<'_>, room: usize) -> crate::pages::Told {
    let all: usize = seen.projects.iter().map(|p| p.unknown.len()).sum();
    if seen.projects.is_empty() {
        return unchecked(cx, room);
    }
    let context = match all {
        0 => ["everything was checked", "all checked"],
        _ => ["could not be checked", "not checked"],
    };
    let role = if all > 0 { Role::Warn } else { Role::Text };
    let value = Line::from(cx.theme.span(role, fmt::number(all as u64)));
    (value, Line::raw(say::fitting(&context, room)))
}

fn lists(cx: &Cx<'_>, seen: &Seen<'_>, room: usize) -> crate::pages::Told {
    let lists = &seen.all.lists;
    let missing = lists.iter().filter(|list| list.refreshed_ms.is_none());
    let oldest = lists.iter().filter_map(|list| list.refreshed_ms).min();
    let value = match (missing.count(), oldest) {
        (0, Some(ms)) => Line::raw(say::fitting(&[cx.facts.time.ago(ms as i64)], room)),
        (n, Some(_)) => {
            let all = lists.len();
            let said = [format!("{n} of {all} never read"), format!("{n} not read")];
            Line::from(cx.theme.span(Role::Warn, say::fitting(&said, room)))
        }
        (_, None) => Line::from(cx.theme.span(Role::Warn, "never read")),
    };
    let failed = lists.iter().any(|list| list.error.is_some());
    let context = match (failed, seen.all.refresh_days) {
        (true, _) => ["the last try failed".into(), "try failed".into()],
        (false, 0) => ["u reads them, nothing else".into(), "u reads them".into()],
        (false, 1) => ["read again each day".into(), "read daily".into()],
        (false, n) => [
            format!("read again after {n} days"),
            format!("every {n} days"),
        ],
    };
    (value, Line::raw(say::fitting(&context, room)))
}
