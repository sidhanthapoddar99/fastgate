//! An opened run in its boxes: the verdict in the title row, the key numbers, what failed, the
//! command that does it again, the time line, and the log, which has the keys. Drawing and the keys that scroll the log both ask
//! [`Plan::of`], so they never disagree.

use super::bars;
use super::head_of;
use super::layout::{Frame, down, inner_room};
use crate::app::log::LogState;
use crate::app::opened::{Opened, Pane, What};
use crate::cx::Cx;
use crate::pages::opened::TimeBox;
use crate::pages::{Detail, Room, opened};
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
    /// What failed, then the command that does it again. Nothing failed in a run that passed.
    told: Vec<(Rect, Detail)>,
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
                told: Vec::new(),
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
        // A cause whose run is gone has none.
        let tiles = match short || matches!(opened.what, What::Cause(_)) {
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
        let (failed, again) = opened::boxes(cx, opened, inner);
        let boxes: Vec<Detail> = failed.into_iter().chain([again]).collect();
        let rows: Vec<u16> = boxes.iter().map(rows_of).collect();
        let (heights, timeline) = shares(free, &rows, wanted);
        // The table comes whole or with fewer rows, so the box may leave a line to the log.
        let timeline = filled(opened, timeline);
        let mut after = rest;
        let told = heights.into_iter().zip(boxes).map(|(height, detail)| {
            let area = Rect { height, ..after };
            after = down(after, height);
            (area, detail)
        });
        let told = told.collect();
        Self {
            tiles,
            told,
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

    /// The button under `at` in the box of what failed or of the command: on its edge, or in its
    /// lines.
    pub(crate) fn button_at(&self, at: Position) -> Option<Button> {
        let (area, detail) = self.told.iter().find(|(area, _)| area.contains(at))?;
        let head = head_of(detail);
        let edge = panel::note(*area, &head)
            .and_then(|note| on_button(note, std::slice::from_ref(&head.note), 0, at));
        edge.or_else(|| on_button(panel::inner(*area), &detail.lines, 0, at))
    }
}

/// The rows of a box that shows all its lines.
fn rows_of(detail: &Detail) -> u16 {
    let lines = u16::try_from(detail.lines.len()).unwrap_or(u16::MAX);
    lines.saturating_add(EDGE_ROWS)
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

/// The rows of each box in `boxes`, which wants so many, and of the time line in `free`, which is
/// what the log leaves. The first box keeps its first line, then the time line has its least or
/// gives way whole, so neither takes the log's rows. What is left goes to the first box, then to
/// the next where it fits whole, then to the time line.
fn shares(free: u16, boxes: &[u16], timeline: u16) -> (Vec<u16>, u16) {
    let first = boxes.first().copied().unwrap_or(0);
    let given = first.min(EDGE_ROWS + 1).min(free);
    let least = timeline_least(timeline);
    let least = if free - given < least { 0 } else { least };
    let mut spare = free - given - least;
    let more = (first - given).min(spare);
    spare -= more;
    let mut heights = vec![given + more];
    for wants in boxes.iter().skip(1) {
        let height = if *wants <= spare { *wants } else { 0 };
        spare -= height;
        heights.push(height);
    }
    let more = match least {
        0 => 0,
        _ => (timeline + EDGE_ROWS).saturating_sub(least).min(spare),
    };
    (heights, least + more)
}

/// `over`: the button under the mouse, whose whole text shows that a click takes it.
pub(super) fn draw(
    cx: &Cx<'_>,
    opened: &Opened,
    buf: &mut Buffer,
    frame: &Frame,
    over: Option<Button>,
) {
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
    for (area, detail) in plan.told.iter().filter(|(area, _)| area.height > 0) {
        let head = head_of(detail);
        let inside = panel::draw(t, buf, *area, &head);
        panel::fill(buf, inside, detail.lines.iter().cloned());
        details::highlight(t, buf, inside, (&detail.lines, 0), over);
        if let Some(edge) = panel::note(*area, &head) {
            details::highlight(t, buf, edge, (&[head.note], 0), over);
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
