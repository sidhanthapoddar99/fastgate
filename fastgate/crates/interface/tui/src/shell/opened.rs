//! An opened run in its boxes: the verdict in the title row, the key numbers, what failed, the
//! time line, and the log, which has the keys. Drawing and the keys that scroll the log both ask
//! [`Plan::of`], so they never disagree.

use super::bars;
use super::head_of;
use super::layout::{Frame, down, inner_room};
use crate::app::log::LogState;
use crate::app::opened::{Opened, Pane};
use crate::cx::Cx;
use crate::pages::opened::TimeBox;
use crate::pages::{Room, opened};
use crate::widgets::details::{self, Button, on_button};
use crate::widgets::highlight::{self, Why};
use crate::widgets::panel::{self, EDGES as EDGE_ROWS, Head, SIDES};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};

/// The log keeps at least this many lines, or a third of a tall page, so the failure and its
/// values are in sight.
const LOG: u16 = 6;
/// The rows of the key numbers.
const TILES: u16 = 4;

/// Where each box of an opened run stands. A box without room is empty.
pub(crate) struct Plan {
    pub(crate) tiles: Rect,
    pub(crate) fault: Rect,
    /// The page is too short for the key numbers, so the command stands on one line.
    pub(crate) short: bool,
    pub(crate) timeline: Rect,
    pub(crate) log: Rect,
}

impl Plan {
    pub(crate) fn of(cx: &Cx<'_>, opened: &Opened, size: (u16, u16)) -> Self {
        let page = Frame::of(size).unfiltered();
        let none = Rect { height: 0, ..page };
        if opened.pane == Pane::LogOnly {
            return Self {
                tiles: none,
                fault: none,
                short: true,
                timeline: none,
                log: page,
            };
        }
        let log_least = |rows: u16| {
            let lines = match &opened.log {
                // One sentence says why there is none.
                LogState::Missing(_) => 2,
                _ => LOG.max(rows / 3),
            };
            lines + EDGE_ROWS
        };
        let wanted = u16::try_from(TimeBox::wanted(opened)).unwrap_or(0);
        // On a page too short for the log, a line of what failed and the time line at its least,
        // the key numbers give way: the title row keeps the verdict and its time.
        let least = EDGE_ROWS + 1 + timeline_least(wanted);
        let short = page.height < TILES + log_least(page.height) + least;
        let tiles = match short || opened::tiles(cx, opened).is_empty() {
            true => none,
            false => Rect {
                height: TILES.min(page.height),
                ..page
            },
        };
        let rest = down(page, tiles.height);
        let inner = page.width.saturating_sub(SIDES);
        let log = log_least(rest.height);
        let free = rest.height.saturating_sub(log);
        let fault_rows = |short: bool| {
            let lines = opened::fault(cx, opened, (inner, short)).lines.len();
            u16::try_from(lines).unwrap_or(u16::MAX) + EDGE_ROWS
        };
        // The table comes whole or with fewer rows, so the box may leave a line to the log.
        let shared = |short: bool| {
            let (fault, timeline) = shares(free, fault_rows(short), wanted);
            (fault, filled(opened, timeline))
        };
        // The command takes lines of its own only where that costs the time line none of its rows.
        let (own, one) = (shared(short), shared(true));
        let short = short || own.1 < one.1;
        let (fault, timeline) = if short { one } else { own };
        let after = down(rest, fault);
        Self {
            tiles,
            fault: Rect {
                height: fault,
                ..rest
            },
            short,
            timeline: Rect {
                height: timeline,
                ..after
            },
            log: down(after, timeline),
        }
    }

    /// The room of the log's lines.
    pub(crate) fn log_room(&self) -> Room {
        inner_room(self.log)
    }
}

/// The rows of the time line's box in at most `rows`, without a line that would stay empty.
fn filled(opened: &Opened, rows: u16) -> u16 {
    let time = TimeBox::of(opened, usize::from(rows.saturating_sub(EDGE_ROWS)));
    let lines = time.map_or(0, |time| time.height());
    rows.min(
        u16::try_from(lines)
            .unwrap_or(u16::MAX)
            .saturating_add(EDGE_ROWS),
    )
}

/// The rows of the time line's box at its least: its head and the selected target. The table under
/// them waits for more room.
fn timeline_least(wanted: u16) -> u16 {
    match wanted {
        0 => 0,
        _ => opened::TIMELINE as u16 + EDGE_ROWS,
    }
}

/// The rows of what failed and of the time line in `free`, which is what the log leaves. What
/// failed keeps its first line, then the time line has its least or gives way whole, so neither
/// takes the log's rows; what is left goes to what failed, then to the time line.
fn shares(free: u16, fault: u16, timeline: u16) -> (u16, u16) {
    let one = EDGE_ROWS + 1;
    let least = timeline_least(timeline);
    let fault_least = fault.min(one).min(free);
    let free = free - fault_least;
    if free < least {
        return (fault.min(fault_least + free).max(fault_least), 0);
    }
    let spare = free - least;
    let fault_more = fault.saturating_sub(fault_least).min(spare);
    let timeline_more = (timeline + EDGE_ROWS)
        .saturating_sub(least)
        .min(spare - fault_more);
    (fault_least + fault_more, least + timeline_more)
}

/// The button under `at` in the box of what failed: on its edge, or in its lines.
pub(crate) fn button_at(cx: &Cx<'_>, opened: &Opened, plan: &Plan, at: Position) -> Option<Button> {
    let area = plan.fault;
    if !area.contains(at) {
        return None;
    }
    let inner = panel::inner(area);
    let detail = opened::fault(cx, opened, (inner.width, plan.short));
    let head = head_of(&detail);
    let edge = panel::note(area, &head)
        .and_then(|note| on_button(note, std::slice::from_ref(&head.note), 0, at));
    edge.or_else(|| on_button(inner, &detail.lines, 0, at))
}

/// `over`: the mouse is over the command, so all of it shows that a click takes it.
pub(super) fn draw(cx: &Cx<'_>, opened: &Opened, buf: &mut Buffer, frame: &Frame, over: bool) {
    let t = cx.theme;
    let title = frame.title;
    let inner = Rect::new(title.x + 1, title.y, title.width.saturating_sub(2), 1);
    super::put(
        buf,
        inner.x,
        inner.y,
        inner.width,
        opened::title(cx, opened, inner.width),
    );
    let plan = Plan::of(cx, opened, (frame.keys.width, frame.keys.y + 1));
    if plan.tiles.height > 0 {
        bars::tiles(cx, opened::tiles(cx, opened), buf, plan.tiles);
    }
    if plan.fault.height > 0 {
        let width = inner_room(plan.fault).width;
        let detail = opened::fault(cx, opened, (width, plan.short));
        let inside = panel::draw(t, buf, plan.fault, &head_of(&detail));
        panel::fill(buf, inside, detail.lines.iter().cloned());
        if over {
            details::highlight(t, buf, inside, (&detail.lines, 0));
        }
    }
    timeline(cx, opened, buf, plan.timeline);
    let log = opened::log(cx, opened, plan.log_room());
    let head = Head {
        title: log.title,
        note: log.right,
        focused: true,
    };
    let inside = panel::draw(t, buf, plan.log, &head);
    panel::fill(buf, inside, log.lines);
}

/// The bars with their table, and in both the line of what is under the mouse or chosen.
fn timeline(cx: &Cx<'_>, opened: &Opened, buf: &mut Buffer, area: Rect) {
    if area.height == 0 {
        return;
    }
    let inside = panel::draw(cx.theme, buf, area, &Head::new("Time line"));
    let Some(time) = TimeBox::of(opened, usize::from(inside.height)) else {
        return;
    };
    panel::fill(buf, inside, time.lines(cx, inside.width));
    for line in time.marked() {
        let y = inside.y + u16::try_from(line).unwrap_or(u16::MAX);
        let row = Rect::new(inside.x, y, inside.width, 1);
        highlight::row(cx.theme, buf, row.intersection(inside), Why::Selected);
    }
}

/// The time line's box and the line of it under the mouse. `None`: the mouse is elsewhere.
pub(crate) fn time_at<'a>(
    cx: &Cx<'_>,
    opened: &'a Opened,
    size: (u16, u16),
    at: Position,
) -> Option<(TimeBox<'a>, usize)> {
    let inside = panel::inner(Plan::of(cx, opened, size).timeline);
    let line = inside.contains(at).then(|| usize::from(at.y - inside.y))?;
    Some((TimeBox::of(opened, usize::from(inside.height))?, line))
}
