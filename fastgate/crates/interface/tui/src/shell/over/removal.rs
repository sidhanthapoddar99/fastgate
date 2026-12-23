//! The box that asks before projects are removed: what goes, what stays and why, and under it the
//! two answers. It opens on Cancel.

use crate::app::mode::RemovalBox;
use crate::cx::Cx;
use crate::fmt;
use crate::pages::Room;
use crate::projects::{Going, Removal, bytes, count, size};
use crate::shell::layout::Frame;
use crate::theme::Role;
use crate::widgets::popup::{self, Popup, rule};
use crate::widgets::wrapped;
use ratatui::text::{Line, Span};

const SAID: &str = "This cannot be undone. Everything fastgate keeps of them goes: runs, failures, \
                    logs, passes and builds. Their own folders stay.";

/// The answers, by the option that a click on their line picks.
const CANCEL: usize = 0;
pub(crate) const REMOVE: usize = 1;

/// Over the list what a removal does, on at most two lines, and a rule; under it a rule and the
/// answers.
const AROUND: u16 = 3 + 3;

/// The lines of the list at once in a window of `size`, for scrolling.
pub(crate) fn rows(size: (u16, u16)) -> usize {
    rows_in(popup::room(Frame::of(size).unfiltered()))
}

fn rows_in(room: u16) -> usize {
    usize::from(room.saturating_sub(AROUND)).max(1)
}

/// How many lines the whole list has.
pub(crate) fn listed(asks: &RemovalBox) -> usize {
    match &asks.read {
        Some(Ok(removal)) => removal.go.len() + removal.stay.len() + removal.faults.len(),
        _ => 1,
    }
}

pub(super) fn popup(cx: &Cx<'_>, asks: &RemovalBox, room: Room) -> Popup {
    let t = cx.theme;
    let mut lines = wrapped(t, Role::Dim, SAID, room.width);
    lines.truncate(2);
    lines.push(rule(t, room.width));
    let rows = rows_in(room.rows);
    match &asks.read {
        None => lines.push(Line::from(t.span(Role::Dim, "Reading what would go…"))),
        Some(Err(why)) => {
            let why = format!("! Nothing can be removed now: {why}");
            lines.extend(
                wrapped(t, Role::Warn, &why, room.width)
                    .into_iter()
                    .take(rows),
            );
        }
        Some(Ok(removal)) => lines.extend(list(cx, removal, room.width, (asks.top, rows))),
    }
    lines.push(rule(t, room.width));
    let mut tags = vec![None; lines.len()];
    lines.push(answer(
        cx,
        !asks.remove,
        "Cancel",
        "nothing is removed",
        true,
    ));
    let goes = asks.goes();
    let does = match goes.len() {
        0 => "Remove".to_owned(),
        n => format!("Remove {}", count(n)),
    };
    let takes = match (goes.is_empty(), &asks.read) {
        (false, _) => sum(goes),
        (true, None) => "what goes is not known yet".to_owned(),
        (true, _) => "nothing can go".to_owned(),
    };
    lines.push(answer(cx, asks.remove, &does, &takes, !goes.is_empty()));
    tags.extend([Some(CANCEL), Some(REMOVE)]);
    let mut title = Line::from(vec![
        t.span(Role::Dim, "Projects · "),
        Span::styled(format!("Remove {}?", count(asks.asked.len())), t.bold()),
    ]);
    let mut said = vec!["↑↓ pick", "Enter do it", "Esc cancel"];
    let all = listed(asks);
    if all > rows {
        let last = (asks.top + rows).min(all);
        let seen = format!("  {} to {last} of {all}", asks.top + 1);
        title.push_span(t.span(Role::Dim, seen));
        said.insert(1, "PgUp/PgDn scroll");
    }
    Popup {
        title,
        lines,
        tags,
        keys: super::setting::keys(t, &said),
    }
}

/// `120 runs, 4,310 rows of the history, 1.2 GB`.
fn sum(goes: &[Going]) -> String {
    let runs = goes.iter().map(|one| one.runs).sum();
    let rows = goes.iter().map(|one| one.rows).sum();
    format!(
        "{}, {} of the history, {}",
        fmt::count(runs, "run", "runs"),
        fmt::count(rows, "row", "rows"),
        size(bytes(goes.iter().map(|one| one.bytes)))
    )
}

/// The projects that go, then those that stay with why, from line `top` on.
fn list(
    cx: &Cx<'_>,
    removal: &Removal,
    width: u16,
    (top, rows): (usize, usize),
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let goes = removal.go.iter().map(|one| {
        let runs = fmt::count(one.runs, "run", "runs");
        let numbers = format!("{runs:>11}{:>10}", size(one.bytes));
        let room = usize::from(width).saturating_sub(fmt::cells(&numbers) + 2);
        // The whole ID, as the command names it, because two projects can have one name.
        let name = fmt::fit(&one.project, room);
        let gap = " ".repeat(room + 2 - fmt::cells(&name));
        Line::from(vec![Span::raw(name), Span::raw(gap), Span::raw(numbers)])
    });
    let stays = removal.stay.iter();
    let stays = stays.map(|stays| format!("! {} stays: {}", stays.project, stays.why));
    let faults = removal.faults.iter().map(|why| format!("! {why}"));
    let not = stays.chain(faults);
    let not = not.map(|text| Line::from(t.span(Role::Warn, fmt::fit(&text, width.into()))));
    goes.chain(not).skip(top).take(rows).collect()
}

/// One answer, `picked` with the mark that the options of a setting have. One that cannot be
/// picked stands back.
fn answer(cx: &Cx<'_>, picked: bool, does: &str, takes: &str, can: bool) -> Line<'static> {
    let t = cx.theme;
    let mark = if picked { "▸ " } else { "  " };
    let does = format!("{does:<20}");
    let does = match (picked, can) {
        (true, _) => Span::styled(does, t.bold()),
        (_, true) => Span::raw(does),
        (_, false) => t.span(Role::Dim, does),
    };
    Line::from(vec![
        t.span(Role::Accent, mark),
        does,
        t.span(Role::Dim, format!("  {takes}")),
    ])
}
