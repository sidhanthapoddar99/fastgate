//! The one place that says where everything goes. Drawing and the keys that move by a screen
//! both ask it, so they never disagree.

mod boxes;
mod cells;
mod sheet;

pub(crate) use boxes::groups;
pub(crate) use cells::{gap, needs, widths};

use crate::app::{App, Shown};
use crate::cx::{Cx, Width};
use crate::pages::{Page, Room};
use crate::widgets::panel::{EDGES, SIDES};
use boxes::{fit_exactly, need, stack, stack_all};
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
/// Of the rows that a list and the detail under it share, the part of the list, in percent. The
/// detail has the rest however much each row says, so nothing jumps while a person goes through
/// them.
const LIST: u16 = 55;
/// The lines a detail under its list keeps in the smallest window, such as a run's ID, its time
/// and its command.
const STACKED_DETAIL: u16 = 3;
/// Its lines where a box stands over the list too, so the list keeps rows to choose from.
const CROWDED_DETAIL: u16 = 2;
/// The list over a detail keeps at least its edges, its head and two rows to select.
const STACKED_LIST: u16 = EDGES + 1 + 2;
/// What a graph over them leaves to both, in percent, where they need it.
const GRAPHED: u16 = 60;
/// From this height of the window on, an empty row parts the filter line from the page.
const ROOMY: u16 = 30;
/// Under the boxes that span the page, the list and the detail keep at least this many rows.
const LOWER: u16 = 10;
/// The rows of the graph where another box stands over it and the page is not very tall.
const SMALL_GRAPH: u16 = 4;
/// From so many rows under that box on, the graph has all it wants.
const TALL: u16 = 40;
/// What that box leaves to the list and a detail under it, beside the rows of the graph.
const UNDER: u16 = 18;
/// The part of the list there, which still has to hold the same rows.
const CROWDED_LIST: u16 = 65;

/// Whether the rows of the window go to the page's list first.
pub(crate) fn short((_, height): (u16, u16)) -> bool {
    height < ROOMY
}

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
    /// Under the filter line, down to the row above the notice. A tall window has an empty row
    /// between the two.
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
        let page = TITLE + 3 + u16::from(!short((width, height)));
        Self {
            head: Rect::new(0, 0, width, 1),
            late: Rect::new(x, TITLE + 1, page_w, 1),
            menu: Rect::new(1, TITLE, menu_w, notice.saturating_sub(TITLE)),
            title: Rect::new(x, TITLE, page_w, 1),
            filter: Rect::new(x, TITLE + 2, page_w, 1),
            page: Rect::new(x, page, page_w, notice.saturating_sub(page)),
            notice: Rect::new(0, notice, width, 1),
            keys: Rect::new(0, height.saturating_sub(1), width, 1),
        }
    }

    /// The page with the filter line's row too, for what has no filter: an opened run, the help.
    pub(crate) fn unfiltered(&self) -> Rect {
        Rect {
            y: self.filter.y,
            height: self.page.bottom() - self.filter.y,
            ..self.page
        }
    }

    /// Where `page` draws, `opened` past its list of projects or not: under its filter line, or
    /// from that line's row when it has none, so every page starts one empty row under its title.
    pub(crate) fn page_of(&self, page: Page, opened: bool) -> Rect {
        match crate::shell::bars::filter::has_line(page, opened) {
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
pub(crate) fn widths_of(size: (u16, u16), on: Page, opened: bool) -> (Width, u16, Width, u16) {
    let page = Frame::of(size).page.width;
    let list = match beside(page, on, opened) {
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
pub(crate) fn beside(page: u16, on: Page, opened: bool) -> bool {
    // These rows are read across the whole page: a project's numbers, and what ran last.
    if on == Page::Recent || (on.has_projects() && !opened) {
        return false;
    }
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
    /// The box right under them: what Disk says was written and saved.
    pub(crate) over: Rect,
    /// The sections that have rows, in their order. The last one of the list takes the rows
    /// that the others leave.
    pub(crate) boxes: Vec<Boxed>,
    /// The box that says why there is no row, in place of the list, or under the boxes that have
    /// some.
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
        let page = frame.page_of(app.page, app.scope.opened());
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
        let side = beside(page.width, app.page, app.scope.opened());
        let over = Rect {
            height: over_rows(shown.model.over_rows(&cx), rest.height, side),
            ..rest
        };
        let rest = down(rest, over.height);
        let under = match side {
            true => LOWER,
            false => LOWER.max(rest.height * GRAPHED / 100),
        };
        let most = match over.height > 0 && rest.height < TALL {
            true => SMALL_GRAPH,
            false => u16::MAX,
        };
        let wanted = shown.model.graph_rows(&cx).min(most);
        let height = wanted
            .min(rest.height / 2)
            .min(rest.height.saturating_sub(under));
        // A box holds at least two lines, or the one that it wants, or it is left out.
        let least = wanted.clamp(EDGES + 1, EDGES + 2);
        let graph = if height < least && app.page == Page::Disk {
            // In the smallest terminal keep the space warning and the preview command.
            let area = tiles;
            tiles.height = 0;
            area
        } else {
            Rect {
                height: if height < least { 0 } else { height },
                ..rest
            }
        };
        let rest = down(page, tiles.height + over.height + graph.height);
        let groups = groups(shown);
        let beside = side && !groups.is_empty();
        let mut body = Self {
            tiles,
            over,
            graph,
            ..Self::default()
        };
        let top = app.state().top;
        let at = app.position();
        if !beside {
            return Some(body.stacked(app, (&cx, shown), &groups, rest));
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
        let mut own = stack(shown, &narrow, list, at, top);
        let instead = instead(shown, &cx, down(list, needs));
        if instead.is_some() {
            fit_exactly(&mut own);
        }
        body.boxes = spanning;
        body.boxes.extend(own);
        body.empty = instead.unwrap_or(list);
        body.below = Rect {
            height: below,
            ..down(list, list.height)
        };
        Some(body)
    }

    /// Puts the list over the detail, on a page that has no room for them side by side.
    fn stacked(
        mut self,
        app: &App,
        (cx, shown): (&Cx<'_>, &Shown),
        groups: &[(usize, Vec<usize>)],
        rest: Rect,
    ) -> Self {
        // On a short page the detail gives way, so the list keeps rows to select.
        let least = match self.graph.height {
            0 => STACKED_DETAIL,
            _ => CROWDED_DETAIL,
        };
        let part = match self.over.height {
            0 => LIST,
            _ => CROWDED_LIST,
        };
        let deep = (rest.height - (rest.height * part).div_ceil(100))
            .max(EDGES + least)
            .min(rest.height.saturating_sub(STACKED_LIST));
        // A short window can fit the whole ranking. Enter opens the detail over it.
        let popup = app.page == Page::CodeQuality && cx.short && cx.scope.opened();
        let kept = if groups.is_empty() || popup { 0 } else { deep };
        let list = Rect {
            height: rest.height.saturating_sub(kept),
            ..rest
        };
        self.boxes = stack(shown, groups, list, app.position(), app.state().top);
        // The detail has the rows that a short list leaves. While a box has no room the list
        // keeps its share, so nothing moves as the selection goes from one box to another.
        if !popup && self.boxes.len() == groups.len() {
            fit_exactly(&mut self.boxes);
        } else if let Some(last) = self.boxes.last_mut() {
            last.area.height = list.bottom() - last.area.y;
        }
        let taken: u16 = self.boxes.iter().map(|b| b.area.height).sum();
        let taken = taken.min(list.height);
        let instead = instead(shown, cx, down(list, taken));
        self.empty = instead.unwrap_or(list);
        let (start, height) = match (kept, instead) {
            (0, _) => (list.height, 0),
            (_, Some(_)) => (list.height, kept),
            (_, None) => (taken, rest.height.saturating_sub(taken)),
        };
        self.detail = Rect {
            height,
            ..down(rest, start)
        };
        self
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

/// Where the page says why one of its lists has no row: in the rows that the boxes above it leave.
/// `None` when each has some, or there is no room.
fn instead(shown: &Shown, cx: &Cx<'_>, left: Rect) -> Option<Rect> {
    (left.height > EDGES && shown.model.instead(cx).is_some()).then_some(left)
}

/// The rows of the box under the key numbers, of `rest` rows: the most of `wanted` that leaves the
/// boxes after it theirs, or none.
fn over_rows(wanted: [u16; 2], rest: u16, side: bool) -> u16 {
    let under = SMALL_GRAPH + if side { LOWER } else { UNDER };
    let fits = |rows: &u16| rest >= rows + under;
    wanted.into_iter().find(fits).unwrap_or(0)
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

/// The rest of the area under its first rows.
pub(crate) fn down(area: Rect, rows: u16) -> Rect {
    let rows = rows.min(area.height);
    Rect {
        y: area.y + rows,
        height: area.height - rows,
        ..area
    }
}

#[cfg(test)]
mod tests;
