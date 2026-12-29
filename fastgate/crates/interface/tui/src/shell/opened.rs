//! An opened run in its boxes: the verdict in the title row, the key numbers, what failed, the
//! command that does it again, the time line or the graph, and the log, which has the keys. Drawing
//! and the keys that scroll the log both ask [`Plan::of`], so they never disagree.

use super::bars;
use super::head_of;
use super::layout::{Frame, down, inner_room};
use crate::app::log::LogState;
use crate::app::opened::{Opened, Pane, What};
use crate::cx::Cx;
use crate::model::shape::Shows;
use crate::pages::opened::RunBox;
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
pub(crate) struct Plan<'a> {
    pub(crate) tiles: Rect,
    /// What failed, then the command that does it again. Nothing failed in a run that passed.
    told: Vec<(Rect, Detail)>,
    /// Of the time line, or of the graph in its place.
    pub(crate) picture: Rect,
    pub(crate) drawn: Option<RunBox<'a>>,
    pub(crate) log: Rect,
}

impl<'a> Plan<'a> {
    pub(crate) fn of(cx: &Cx<'_>, opened: &'a Opened, size: (u16, u16)) -> Self {
        let page = Frame::of(size).unfiltered();
        let none = Rect { height: 0, ..page };
        if opened.pane == Pane::LogOnly {
            return Self {
                tiles: none,
                told: Vec::new(),
                picture: none,
                drawn: None,
                log: page,
            };
        }
        let inner = page.width.saturating_sub(SIDES);
        let wanted = u16::try_from(RunBox::wanted(cx, opened, inner)).unwrap_or(0);
        // On a page too short for the log, a line of what failed and the picture at its least,
        // the key numbers give way: the title row keeps the verdict and its time.
        let least = EDGE_ROWS + 1 + picture_least(wanted);
        let short = page.height < TILES + log_least(opened, page.height) + least;
        // A cause whose run is gone has none.
        let tiles = match short || matches!(opened.what, What::Cause(_)) {
            true => none,
            false => Rect {
                height: TILES.min(page.height),
                ..page
            },
        };
        let rest = down(page, tiles.height);
        let gives_way = log_gives_way(opened, page.height) && wanted > 0;
        let log = match gives_way {
            true => 0,
            false => log_least(opened, rest.height),
        };
        let free = rest.height.saturating_sub(log);
        let (failed, again) = opened::boxes(cx, opened, inner);
        let boxes: Vec<Detail> = failed.into_iter().chain([again]).collect();
        let mut rows: Vec<u16> = boxes.iter().map(rows_of).collect();
        if gives_way {
            // A person asked for the picture, so it comes before all but the first box.
            rows.truncate(1);
            rows[0] = rows[0].min(EDGE_ROWS + 2);
        }
        let (heights, most) = shares(free, &rows, wanted);
        let lines = usize::from(most.saturating_sub(EDGE_ROWS));
        let drawn = RunBox::of(cx, opened, (inner, lines)).filter(|_| lines > 0);
        // The table comes whole or with fewer rows, so the box may leave a line to the log.
        let filled = drawn.as_ref().map_or(0, RunBox::height);
        let filled = u16::try_from(filled).unwrap_or(u16::MAX);
        let picture = most.min(filled.saturating_add(EDGE_ROWS));
        // Less than a line of the log is no use, so the picture keeps its rows.
        let picture = match gives_way && most - picture <= EDGE_ROWS {
            true => most,
            false => picture,
        };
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
            picture: Rect {
                height: picture,
                ..after
            },
            drawn,
            log: down(after, picture),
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

/// The rows of the log's box at its least, on a page of so many rows.
fn log_least(opened: &Opened, rows: u16) -> u16 {
    let lines = match &opened.log {
        // One sentence says why there is none.
        LogState::Missing(_) => 2,
        _ => LOG.max(rows / 3),
    };
    lines + EDGE_ROWS
}

/// Whether a page of so many rows has no room for the picture beside a log of `log` rows and the
/// first line of what failed.
fn too_short(page: u16, log: u16) -> bool {
    page < log + EDGE_ROWS + 1 + picture_least(1)
}

/// Whether the picture stands in the place of the log. That holds for every target of the run,
/// also for one without a log, so the picture keeps its size from one target to the next.
fn log_gives_way(opened: &Opened, page: u16) -> bool {
    opened.pictured && too_short(page, LOG + EDGE_ROWS)
}

/// What a window too short for the picture and the log shows of the two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InView {
    Both,
    Log,
    Picture,
}

impl InView {
    pub(crate) fn of(opened: &Opened, size: (u16, u16)) -> Self {
        let page = Frame::of(size).unfiltered().height;
        let view = match opened.pane {
            Pane::Whole if log_gives_way(opened, page) => Self::Picture,
            Pane::Whole if too_short(page, log_least(opened, page)) => Self::Log,
            _ => return Self::Both,
        };
        // Nothing has a picture but a run with targets.
        let pictures = matches!(opened.what, What::Run(_)) && !opened.targets().is_empty();
        if pictures { view } else { Self::Both }
    }
}

/// The rows of a box that shows all its lines.
fn rows_of(detail: &Detail) -> u16 {
    let lines = u16::try_from(detail.lines.len()).unwrap_or(u16::MAX);
    lines.saturating_add(EDGE_ROWS)
}

/// The rows of the picture's box at its least: of the time line its head and the selected target,
/// whose table under them waits for more room, and of the graph as many of its lines.
fn picture_least(wanted: u16) -> u16 {
    match wanted {
        0 => 0,
        _ => opened::TIMELINE as u16 + EDGE_ROWS,
    }
}

/// The rows of each box in `boxes`, which wants so many, and of the picture in `free`, which is
/// what the log leaves. The first box keeps its first line, then the picture has its least or
/// gives way whole, so neither takes the log's rows. What is left goes to the first box, then to
/// the next where it fits whole, then to the picture.
fn shares(free: u16, boxes: &[u16], picture: u16) -> (Vec<u16>, u16) {
    let first = boxes.first().copied().unwrap_or(0);
    let given = first.min(EDGE_ROWS + 1).min(free);
    let least = picture_least(picture);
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
        _ => (picture + EDGE_ROWS).saturating_sub(least).min(spare),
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
        bars::tiles::tiles(cx, opened::tiles(cx, opened), buf, plan.tiles);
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
    picture(cx, &plan, buf);
    if plan.log.height <= EDGE_ROWS {
        return;
    }
    let log = opened::log(cx, opened, plan.log_room());
    let head = Head {
        title: log.title,
        note: log.right,
        focused: true,
    };
    let inside = panel::draw(t, buf, plan.log, &head);
    panel::fill(buf, inside, log.lines);
}

/// The bars with their table, or the graph, and in each what is under the mouse or chosen.
fn picture(cx: &Cx<'_>, plan: &Plan<'_>, buf: &mut Buffer) {
    let Some(drawn) = plan.drawn.as_ref().filter(|_| plan.picture.height > 0) else {
        return;
    };
    let (title, _) = opened::head(cx);
    let mut head = Head::new(title);
    head.note = drawn.note().into();
    let inside = panel::draw(cx.theme, buf, plan.picture, &head);
    panel::fill(buf, inside, drawn.lines(cx, inside.width));
    for (line, cells) in drawn.marked(inside.width) {
        let y = inside.y + u16::try_from(line).unwrap_or(u16::MAX);
        let width = cells.end.saturating_sub(cells.start);
        let row = Rect::new(inside.x + cells.start, y, width, 1);
        highlight::row(cx.theme, buf, row.intersection(inside), Why::Selected);
    }
}

/// The box of the picture and the line and the cell of it under the mouse. `None`: the mouse is
/// elsewhere.
pub(crate) fn picture_at<'a>(
    cx: &Cx<'_>,
    opened: &'a Opened,
    size: (u16, u16),
    at: Position,
) -> Option<(RunBox<'a>, (usize, u16))> {
    let plan = Plan::of(cx, opened, size);
    let inside = panel::inner(plan.picture);
    let place = (
        usize::from(at.y.checked_sub(inside.y)?),
        at.x.checked_sub(inside.x)?,
    );
    Some((plan.drawn.filter(|_| inside.contains(at))?, place))
}

/// The picture whose name in the title of its box stands under the mouse.
pub(crate) fn shows_at(
    cx: &Cx<'_>,
    opened: &Opened,
    size: (u16, u16),
    at: Position,
) -> Option<Shows> {
    let area = Plan::of(cx, opened, size).picture;
    let (line, places) = opened::head(cx);
    let title = panel::title(area, &Head::new(line)).filter(|title| title.contains(at))?;
    let cell = at.x - title.x;
    let mut places = places.into_iter();
    let (_, shows) = places.find(|(cells, _)| cells.contains(&cell))?;
    Some(shows)
}
