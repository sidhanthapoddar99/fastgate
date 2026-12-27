//! The one place that says where everything goes. Drawing and the keys that move by a screen
//! both ask it, so they never disagree.

mod sheet;

use crate::app::{App, Shown};
use crate::cx::Width;
use crate::pages::{Column, Page, Room, Size};
use crate::widgets::panel::{EDGES, SIDES};
use ratatui::layout::Rect;

/// The row of the page's title, under the head. The row under it is empty, or says that the
/// document is late, so the title reads apart from the filter line on every page.
const TITLE: u16 = 1;
/// Below this the view only asks for more room.
pub(crate) const LEAST: (u16, u16) = (80, 20);
/// The texts of a row start here, because the mark of the selected row stands before them.
pub(crate) const INDENT: u16 = 3;
/// A notice covers at most this many rows.
pub(crate) const NOTICE: u16 = 4;
/// The side menu with the pages' names, and with their keys and signs alone.
const MENU: u16 = 22;
const KEYS: u16 = 9;
/// From this width the menu has room for the names.
const NAMES: u16 = 110;
/// Below this width of the page the detail never stands beside the list, because it would have
/// too few cells itself.
const BESIDE: u16 = 88;
/// The rows of a key number: its edges, the value and what to hold it against.
const TILE: u16 = 4;
/// The list over a detail keeps at least its edges, its head and two rows to select.
const STACKED_LIST: u16 = EDGES + 1 + 2;
/// Under the boxes that span the page, the list and the detail keep at least this many rows.
const LOWER: u16 = 10;

pub(crate) fn fits((width, height): (u16, u16)) -> bool {
    width >= LEAST.0 && height >= LEAST.1
}

/// The parts that every page has at the same place.
pub(crate) struct Frame {
    pub(crate) head: Rect,
    /// The warning of a late document, in the empty row between the title and the filter line.
    pub(crate) late: Rect,
    pub(crate) menu: Rect,
    /// The page's name and its question, or Activity's tabs. One empty row stands under it on
    /// every page, so the title reads apart from what follows.
    pub(crate) title: Rect,
    /// The days and the project the page follows, as chips.
    pub(crate) filter: Rect,
    /// Under the filter line, down to the row above the notice.
    pub(crate) page: Rect,
    pub(crate) notice: Rect,
    pub(crate) keys: Rect,
}

impl Frame {
    pub(crate) fn of((width, height): (u16, u16)) -> Self {
        let notice = height.saturating_sub(2);
        let menu_w = if width >= NAMES { MENU } else { KEYS };
        let x = 1 + menu_w + 1;
        let page_w = width.saturating_sub(x + 1);
        Self {
            head: Rect::new(0, 0, width, 1),
            late: Rect::new(x, TITLE + 1, page_w, 1),
            menu: Rect::new(1, TITLE, menu_w, notice.saturating_sub(TITLE)),
            title: Rect::new(x, TITLE, page_w, 1),
            filter: Rect::new(x, TITLE + 2, page_w, 1),
            page: Rect::new(x, TITLE + 3, page_w, notice.saturating_sub(TITLE + 3)),
            notice: Rect::new(0, notice, width, 1),
            keys: Rect::new(0, height.saturating_sub(1), width, 1),
        }
    }

    /// The page with the filter line's row too, for what has no filter: an opened run, the help.
    pub(crate) fn unfiltered(&self) -> Rect {
        Rect {
            y: self.filter.y,
            height: self.page.height + 1,
            ..self.page
        }
    }

    /// Where `page` draws: under its filter line, or from that line's row when it has none, so
    /// every page starts one empty row under its title.
    pub(crate) fn page_of(&self, page: Page) -> Rect {
        match crate::shell::bars::filter::has_line(page) {
            true => self.page,
            false => self.unfiltered(),
        }
    }

    /// Whether the menu shows the pages' names, or only their keys and signs.
    pub(crate) fn named(&self) -> bool {
        self.menu.width >= MENU
    }
}

/// The widths a page lays its rows out for: the class of the list's own boxes, the list's cells
/// inside a box, and the class of the boxes that span the whole page.
pub(crate) fn widths_of(size: (u16, u16), on: Page) -> (Width, u16, Width, u16) {
    let page = Frame::of(size).page.width;
    let list = match beside(page, on) {
        true => list_width(page, on.split()),
        false => page,
    };
    let inner = |w: u16| w.saturating_sub(SIDES);
    (
        Width::of(inner(list)),
        inner(list),
        Width::of(inner(page)),
        inner(page),
    )
}

/// Whether the detail stands beside the list on a page `page` cells wide: where both have room,
/// and the list keeps its core columns. Otherwise it stands under the list.
pub(crate) fn beside(page: u16, on: Page) -> bool {
    let list = list_width(page, on.split()).saturating_sub(SIDES);
    page >= BESIDE && list >= on.least_list()
}

fn list_width(page: u16, split: u16) -> u16 {
    page.saturating_mul(split.min(100)) / 100
}

/// One box of the list: the section it shows, where it stands, its lines inside, and which of
/// its rows are in view.
#[derive(Debug, Clone)]
pub(crate) struct Boxed {
    pub(crate) group: usize,
    pub(crate) area: Rect,
    pub(crate) lines: Vec<Piece>,
    /// Its rows as places among the listed rows, all of them.
    pub(crate) rows: Vec<usize>,
    /// The first of them in view.
    pub(crate) top: usize,
    /// Only some of its rows are in view at once.
    pub(crate) limited: bool,
    /// Its last row is the sum of the others, which stays in view under them.
    pub(crate) sum: bool,
}

impl Boxed {
    /// How many of its rows are in view.
    pub(crate) fn shown(&self) -> usize {
        self.lines
            .iter()
            .filter(|p| matches!(p, Piece::Row(_)))
            .count()
    }
}

/// One line inside a box of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Piece {
    Head,
    /// An empty line before a heading.
    Gap,
    /// The heading over this listed row, inside its box.
    Heading(usize),
    /// A place among the listed rows.
    Row(usize),
}

/// Where the parts of a page go. A part without room is empty.
#[derive(Default)]
pub(crate) struct Body {
    pub(crate) tiles: Rect,
    /// The sections that have rows, in their order. The last one of the list takes the rows
    /// that the others leave.
    pub(crate) boxes: Vec<Boxed>,
    /// The box that says why there is no row, in place of the list.
    pub(crate) empty: Rect,
    pub(crate) detail: Rect,
    /// The box under the detail: Now's charts.
    pub(crate) below: Rect,
    /// The box across the page over the list: Activity's graphs.
    pub(crate) graph: Rect,
    /// On a page that scrolls as a whole, which part of it is in view. The areas above are then
    /// places on the sheet, not on the screen.
    pub(crate) sheet: Option<sheet::Sheet>,
}

impl Body {
    /// `None` until there is a document.
    pub(crate) fn of(app: &App) -> Option<Self> {
        let (cx, shown) = (app.cx()?, app.shown.as_ref()?);
        let frame = Frame::of(app.size);
        let page = frame.page_of(app.page);
        let tiled = shown.model.tiled();
        if app.page.is_setup() && !shown.rows.is_empty() {
            return Some(sheet::body(app, shown, tiled, page));
        }
        let mut tiles = match tiled {
            false => Rect { height: 0, ..page },
            true => Rect {
                height: TILE.min(page.height),
                ..page
            },
        };
        let rest = down(page, tiles.height);
        // The graph takes at most half of what the tiles leave, and gives way so that the list
        // keeps rows to select and, under it, the detail its rows.
        let side = beside(page.width, app.page);
        let under = match side {
            true => LOWER,
            false => detail_rows(app.page, app.size.1) + EDGES + LOWER / 2,
        };
        let height = shown
            .model
            .graph_rows(&cx)
            .min(rest.height / 2)
            .min(rest.height.saturating_sub(under));
        // A box holds at least two lines, or it is left out.
        let graph = if height < EDGES + 2 && app.page == Page::Disk {
            // In the smallest terminal keep the space warning and the preview command.
            let area = tiles;
            tiles.height = 0;
            area
        } else {
            Rect {
                height: if height < EDGES + 2 { 0 } else { height },
                ..rest
            }
        };
        let rest = down(page, tiles.height + graph.height);
        let groups = groups(shown);
        let beside = side && !groups.is_empty();
        let mut body = Self {
            tiles,
            graph,
            ..Self::default()
        };
        let top = app.state().top;
        let at = app.position();
        if !beside {
            // On a short page the detail gives way, so the list keeps rows to select.
            let deep = (detail_rows(app.page, app.size.1) + EDGES)
                .min(rest.height.saturating_sub(STACKED_LIST));
            let kept = if groups.is_empty() { 0 } else { deep };
            let list = Rect {
                height: rest.height.saturating_sub(kept),
                ..rest
            };
            body.boxes = stack(shown, &groups, list, at, top);
            body.empty = list;
            let taken: u16 = body.boxes.iter().map(|b| b.area.height).sum();
            // The detail stands under the list and has the rows a short list leaves.
            let (start, height) = match kept {
                0 => (list.height, 0),
                _ => {
                    let start = taken.min(list.height);
                    (start, rest.height.saturating_sub(start))
                }
            };
            body.detail = Rect {
                height,
                ..down(rest, start)
            };
            return Some(body);
        }
        let (wide, narrow): (Vec<_>, Vec<_>) = groups
            .into_iter()
            .partition(|(g, _)| shown.sections[*g].wide);
        let most = rest.height.saturating_sub(LOWER);
        // The boxes over the whole page keep their order, since the detail beside the list
        // tells the selected one; the list's own boxes keep the selected row in sight.
        let mut spanning = stack_all(
            shown,
            &wide,
            Rect {
                height: most,
                ..rest
            },
            at,
            top,
        );
        fit_exactly(&mut spanning);
        let used: u16 = spanning.iter().map(|b| b.area.height).sum();
        let lower = down(rest, used);
        let list_w = list_width(page.width, app.page.split());
        // The box below goes under the list, so the detail has the whole height beside them. A
        // short list takes only the lines its rows need, and the box below takes the rest.
        let least = shown.model.below_rows(&cx).min(lower.height / 2);
        let needs: u16 = narrow.iter().map(|g| need(shown, g)).sum();
        let below = match least {
            0 => 0,
            least => lower.height.saturating_sub(needs).max(least),
        };
        let list = Rect {
            width: list_w,
            height: lower.height - below,
            ..lower
        };
        body.detail = Rect {
            x: lower.x + list_w + 1,
            width: lower.width.saturating_sub(list_w + 1),
            ..lower
        };
        body.boxes = spanning;
        body.boxes.extend(stack(shown, &narrow, list, at, top));
        body.empty = list;
        body.below = Rect {
            height: below,
            ..down(list, list.height)
        };
        Some(body)
    }

    /// How many rows the box of the selected row shows, or a sheet's window: the step of one
    /// screen.
    pub(crate) fn screen(&self, at: Option<usize>) -> usize {
        if let Some(sheet) = &self.sheet {
            return self.rows_in(sheet.view()).count().max(1);
        }
        let held = |b: &&Boxed| at.is_some_and(|at| b.rows.contains(&at));
        let found = self.boxes.iter().find(held).or(self.boxes.last());
        found.map_or(1, Boxed::shown)
    }

    /// Where what scrolls starts: a sheet's lines, else the rows of the list's last box.
    pub(crate) fn top(&self) -> usize {
        match &self.sheet {
            Some(sheet) => usize::from(sheet.top),
            None => self.boxes.last().map_or(0, |b| b.top),
        }
    }

    /// The room of the detail's lines inside its box.
    #[cfg(test)]
    pub(crate) fn detail_room(&self) -> Room {
        inner_room(self.detail)
    }
}

/// The marked part of a scroll bar of `room` cells beside `whole` lines: its length, and its
/// start where the first line in view is `top`, at most `last`.
pub(crate) fn thumb(whole: usize, (top, last): (usize, usize), room: u16) -> (u16, u16) {
    let height = usize::from(room);
    let long = (height * height / whole.max(1)).clamp(1, height.max(1));
    let above = (height.saturating_sub(long) * top).checked_div(last);
    let cells = |n: usize| u16::try_from(n).unwrap_or(room);
    (cells(long), cells(above.unwrap_or(0)))
}

/// The room of the lines inside a box of this area.
pub(crate) fn inner_room(area: Rect) -> Room {
    Room {
        width: area.width.saturating_sub(SIDES),
        rows: area.height.saturating_sub(EDGES),
    }
}

/// The sections that have rows, each with its rows as places among the listed ones.
fn groups(shown: &Shown) -> Vec<(usize, Vec<usize>)> {
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for row in 0..shown.rows.len() {
        let group = shown.group_of(row);
        match groups.last_mut() {
            Some((g, rows)) if *g == group => rows.push(row),
            _ => groups.push((group, vec![row])),
        }
    }
    groups
}

/// Boxes one under the other in `area`. Each takes what its rows need and the last one takes the
/// rest; when not all fit, each box keeps at least a row and shows the selected one.
/// The rows a later box keeps whole.
const FEW: usize = 3;

/// The boxes one above the other. Where the selected row's box has no room, the boxes just
/// before it give way, so the row a person chose stays in sight.
fn stack(
    shown: &Shown,
    groups: &[(usize, Vec<usize>)],
    area: Rect,
    at: Option<usize>,
    top: usize,
) -> Vec<Boxed> {
    let boxes = stack_all(shown, groups, area, at, top);
    let holds = |boxes: &[Boxed]| at.is_none_or(|at| boxes.iter().any(|b| b.rows.contains(&at)));
    let chosen = at.and_then(|at| groups.iter().position(|g| g.1.contains(&at)));
    let Some(chosen) = chosen.filter(|_| !holds(&boxes)) else {
        return boxes;
    };
    let mut kept = groups.to_vec();
    for before in (0..chosen).rev() {
        kept.remove(before);
        let fewer = stack_all(shown, &kept, area, at, top);
        if holds(&fewer) {
            return fewer;
        }
    }
    boxes
}

/// The lines a box needs for all its rows: its edges, its head and the rows.
fn need(shown: &Shown, (g, rows): &(usize, Vec<usize>)) -> u16 {
    let head = u16::from(shown.sections.get(*g).is_some_and(|s| s.head));
    EDGES + head + u16::try_from(rows.len()).unwrap_or(u16::MAX)
}

fn stack_all(
    shown: &Shown,
    groups: &[(usize, Vec<usize>)],
    area: Rect,
    at: Option<usize>,
    top: usize,
) -> Vec<Boxed> {
    let head = |g: usize| u16::from(shown.sections.get(g).is_some_and(|s| s.head));
    let need = |group: &(usize, Vec<usize>)| need(shown, group);
    let least = |(g, _): &(usize, Vec<usize>)| EDGES + head(*g) + 1;
    // A later box of a few rows, such as a total, keeps them all, so the boxes before it give way.
    let kept = |group: &(usize, Vec<usize>)| match group.1.len() <= FEW {
        true => need(group),
        false => least(group),
    };
    let mut boxes = Vec::new();
    let mut y = area.y;
    for (n, group) in groups.iter().enumerate() {
        let after: u16 = groups[n + 1..].iter().map(kept).sum();
        let left = area.bottom().saturating_sub(y);
        // Without room for every box the first ones stay whole and the later ones give way.
        let after = if left >= least(group) + after {
            after
        } else {
            0
        };
        let last = n + 1 == groups.len();
        let height = match last {
            true => left,
            false => need(group).min(left.saturating_sub(after)),
        };
        if height < least(group) {
            break;
        }
        let rect = Rect { y, height, ..area };
        let room = usize::from(height - EDGES - head(group.0));
        let selected = at.and_then(|at| group.1.iter().position(|r| *r == at));
        let first = window(group.1.len(), room, if last { top } else { 0 }, selected);
        let mut lines = Vec::new();
        if head(group.0) > 0 {
            lines.push(Piece::Head);
        }
        let end = (first + room).min(group.1.len());
        lines.extend(group.1[first..end].iter().map(|r| Piece::Row(*r)));
        boxes.push(Boxed {
            group: group.0,
            area: rect,
            lines,
            rows: group.1.clone(),
            top: first,
            limited: false,
            sum: false,
        });
        y += height;
    }
    boxes
}

/// The boxes that span the page take only what their rows need, so the list under them starts
/// where they end.
fn fit_exactly(boxes: &mut [Boxed]) {
    let mut y = boxes.first().map_or(0, |b| b.area.y);
    for b in boxes.iter_mut() {
        let height = EDGES + u16::try_from(b.lines.len()).unwrap_or(0);
        b.area = Rect {
            y,
            height: height.min(b.area.height),
            ..b.area
        };
        y += b.area.height;
    }
}

/// The first row in view of `count` rows in `room` lines. It moves only as far as the selected
/// row needs, and back up while the end stays in view.
fn window(count: usize, room: usize, before: usize, selected: Option<usize>) -> usize {
    let most = count.saturating_sub(room);
    let mut top = before.min(most);
    if let Some(at) = selected {
        top = top.min(at).max((at + 1).saturating_sub(room));
    }
    top.min(most)
}

/// The rest of the area under its first rows.
pub(crate) fn down(area: Rect, rows: u16) -> Rect {
    let rows = rows.min(area.height);
    Rect {
        y: area.y + rows,
        height: area.height - rows,
        ..area
    }
}

/// How many rows the detail has under the list when it does not stand beside it. It depends on
/// the page and the height alone, so a move of the selection never moves the list. Runs, Errors
/// and Speed stand under their lists up to wide windows, so their least shows their first part
/// whole: where it ran, what failed and why, or the target's facts.
pub(crate) fn detail_rows(page: Page, height: u16) -> u16 {
    let (small, large) = match page {
        Page::Now => (3, 6),
        Page::Runs => (5, 16),
        Page::Errors => (5, 13),
        Page::Speed => (5, 13),
        Page::Disk => (4, 16),
        Page::Activity => (3, 12),
        Page::Improve | Page::Analytics => (4, 15),
        Page::Vulnerabilities => (5, 13),
        Page::Global | Page::Project | Page::Local | Page::InForce => (2, 4),
        Page::RemoteCi | Page::SlopGuard | Page::CodeQuality => (2, 4),
        Page::Integrations | Page::Export => (2, 4),
    };
    small + (large - small) * height.clamp(30, 40).saturating_sub(30) / 10
}

/// The cells between two columns: one in a list beside a detail, where every cell counts.
pub(crate) fn gap(whole: u16) -> u16 {
    if whole < 64 { 1 } else { 2 }
}

/// The cells `columns` need side by side, with the gaps a list of that many cells has. A column
/// that takes the rest counts as none.
pub(crate) fn needs(columns: &[Column]) -> u16 {
    let fixed: u16 = columns
        .iter()
        .map(|c| match c.size {
            Size::Cells(n) => n,
            Size::Rest => 0,
        })
        .sum();
    let between =
        |whole: u16| gap(whole) * u16::try_from(columns.len().saturating_sub(1)).unwrap_or(0);
    // The gap grows with the list, so ask again at the width first found.
    fixed + between(fixed + between(0))
}

/// How many cells each column has: what it asks for, and the rest for the one that takes it.
/// Two spaces stand between columns.
pub(crate) fn widths(columns: &[Column], whole: u16) -> Vec<u16> {
    let between = gap(whole) * u16::try_from(columns.len().saturating_sub(1)).unwrap_or(0);
    let cells = |rest: u16| {
        columns.iter().map(move |c| match c.size {
            Size::Cells(n) => n,
            Size::Rest => rest,
        })
    };
    let asked: u16 = cells(0).sum();
    cells(whole.saturating_sub(asked + between)).collect()
}

#[cfg(test)]
mod tests;
