//! The slowest tests of the selected target. A test has no time of the week before, so its
//! newest time stands beside its usual one.

use super::super::rows::Row;
use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::model::speed::{Change, change};
use crate::pages::Side;
use crate::theme::Role;
use crate::widgets::{filled, wrapped};
use fastgate_status::CaseTimes;
use ratatui::text::{Line, Span};

/// How the store names a target that is one command and reports no tests of its own.
const WHOLE: &str = "(the whole command)";
/// Fewer runs of a test say nothing of what is usual for it.
const ENOUGH: u32 = crate::model::speed::ENOUGH as u32;

/// The usual and the newest time, and the difference: `  1m 02s   1m 10s  ▲ 8.1s`.
const NUMBERS: u16 = 9 + 9 + 2 + 8;

/// The tests, or why there is none to show.
fn listed(row: &Row) -> Result<Vec<&CaseTimes>, String> {
    let tests = match &row.tests {
        Ok(tests) => tests,
        Err(Gap::Reading) => return Err("reading…".into()),
        Err(gap) => return Err(format!("unknown: {}", gap.why())),
    };
    let own: Vec<&CaseTimes> = tests.iter().filter(|c| c.case_id != WHOLE).collect();
    match own.is_empty() {
        false => Ok(own),
        true if tests.is_empty() => Err("No test of it has a kept time.".into()),
        true => Err("It runs as one command and reports no single tests.".into()),
    }
}

/// Whether it has tests of its own to list.
pub(super) fn any(row: &Row) -> bool {
    listed(row).is_ok()
}

/// The head and the tests, in at most `rows` lines.
pub(super) fn block(cx: &Cx<'_>, row: &Row, width: u16, rows: usize) -> Vec<Line<'static>> {
    let t = cx.theme;
    let head = Line::from(t.span(Role::Dim, "Slowest tests"));
    let tests = match listed(row) {
        Ok(tests) => tests,
        Err(why) => {
            let mut lines = vec![head];
            lines.extend(wrapped(t, Role::Dim, &why, width));
            lines.truncate(rows);
            return lines;
        }
    };
    let name = width.saturating_sub(NUMBERS);
    // Where a name would be cut beside its numbers, each test takes two lines instead.
    let cut = |test: &&CaseTimes| short(&test.case_id, usize::from(name)) != test.case_id;
    if tests.iter().take(rows.saturating_sub(1)).any(cut) {
        return stacked(cx, head, &tests, (width, rows));
    }
    let mut head = filled(head, name, Side::Left);
    head.push_span(t.span(Role::Dim, format!("{:>9}{:>9}", "Usual", "Newest")));
    let lines = tests.into_iter().take(rows.saturating_sub(1)).map(|test| {
        let shown = short(&test.case_id, usize::from(name));
        let mut line = filled(Line::raw(shown), name, Side::Left);
        line.push_span(Span::raw(format!("{:>9}", usual(test))));
        line.push_span(Span::raw(format!("{:>9}  ", fmt::took(test.last_ms))));
        line.push_span(moved(cx, test));
        line
    });
    std::iter::once(head).chain(lines).collect()
}

/// Each name on a line of its own, and its numbers under it.
fn stacked(
    cx: &Cx<'_>,
    head: Line<'static>,
    tests: &[&CaseTimes],
    (width, rows): (u16, usize),
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let mut lines = vec![head];
    for test in tests.iter().take(rows.saturating_sub(1) / 2) {
        lines.push(Line::raw(short(&test.case_id, usize::from(width))));
        let mut numbers = Line::from(vec![
            t.span(Role::Dim, "  usual "),
            Span::raw(usual(test)),
            t.span(Role::Dim, "  newest "),
            Span::raw(fmt::took(test.last_ms)),
            Span::raw("  "),
        ]);
        numbers.push_span(moved(cx, test));
        lines.push(numbers);
    }
    lines
}

fn usual(test: &CaseTimes) -> String {
    if test.runs < ENOUGH {
        "—".into()
    } else {
        fmt::took(test.p50_ms)
    }
}

/// The newest time against the usual one. One run proves little, so only one that stands out
/// gets a mark, and a change under a second is left out.
fn moved(cx: &Cx<'_>, test: &CaseTimes) -> Span<'static> {
    let before = (test.runs >= ENOUGH).then_some(test.p50_ms);
    let change = change(Some(test.last_ms), before);
    match change {
        Change::Slower { by, .. } if change.stands_out() => {
            cx.theme.span(Role::Warn, format!("▲ {}", fmt::took(by)))
        }
        Change::Slower { .. } | Change::Faster { .. } => {
            Span::raw(change.plain().unwrap_or_default())
        }
        Change::Little { .. } | Change::Same | Change::Unknown => Span::raw(""),
    }
}

/// A name that is too long loses its modules first, because its end tells tests apart.
fn short(name: &str, room: usize) -> String {
    let mut rest = name;
    while fmt::cells(rest) > room {
        match rest.split_once("::") {
            Some((_, end)) if !end.is_empty() => rest = end,
            _ => break,
        }
    }
    fmt::fit(rest, room)
}
