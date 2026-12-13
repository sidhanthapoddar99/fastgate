//! The one place that says where everything goes. Drawing and the keys that move by a screen
//! both ask it, so they never disagree.

use crate::app::{App, Shown};
use crate::cx::{Cx, Width};
use crate::pages::{Column, Page, Room, Size};
use crate::shell::table::{self, Plan};
use ratatui::layout::Rect;

/// Below this the view only asks for more room.
pub(crate) const LEAST: (u16, u16) = (80, 20);
/// From this width the detail stands beside the list.
const BESIDE: u16 = 200;
/// The list's width then, the same as a screen of 120.
const LIST: u16 = 120;
/// The texts of a row start here, because the mark of the selected row stands before them.
pub(crate) const INDENT: u16 = 3;
/// A notice covers at most this many rows.
pub(crate) const NOTICE: u16 = 4;

pub(crate) fn fits((width, height): (u16, u16)) -> bool {
    width >= LEAST.0 && height >= LEAST.1
}

/// The rows that every page has at the same place.
pub(crate) struct Frame {
    pub(crate) bar: Rect,
    /// The warning of a late document. Empty otherwise, so nothing moves when it comes.
    pub(crate) late: Rect,
    pub(crate) question: Rect,
    pub(crate) tiles: Rect,
    /// Under the key numbers, down to the row above the notice.
    pub(crate) body: Rect,
    /// From under the question to the row above the notice: the help, the list of projects.
    pub(crate) page: Rect,
    /// From the question on: an opened run brings its own title.
    pub(crate) opened: Rect,
    pub(crate) notice: Rect,
    pub(crate) keys: Rect,
}

impl Frame {
    pub(crate) fn of((width, height): (u16, u16)) -> Self {
        let row = |y: u16, rows: u16| Rect::new(0, y, width, rows);
        let last = height.saturating_sub(1);
        let notice = last.saturating_sub(1);
        // Short screens leave out the third line of the key numbers.
        let tiles = if height < 24 { 2 } else { 3 };
        let body = 4 + tiles + 1;
        Self {
            bar: row(0, 1),
            late: row(1, 1),
            question: row(2, 1),
            tiles: row(4, tiles),
            body: row(body, notice.saturating_sub(body)),
            page: row(4, notice.saturating_sub(4)),
            opened: Rect::new(1, 2, width.saturating_sub(2), notice.saturating_sub(2)),
            notice: row(notice, 1),
            keys: row(last, 1),
        }
    }

    /// On a very wide screen the detail stands beside the list, from the key numbers down.
    fn beside(&self, width: u16) -> Rect {
        Rect {
            x: LIST,
            width: (width - LIST - 1).min(102),
            height: self.notice.y.saturating_sub(self.tiles.y),
            ..self.tiles
        }
    }
}

/// Where the parts of a page go. A part without room has no rows.
pub(crate) struct Body {
    pub(crate) intro: Rect,
    /// The table, or the sentence in its place.
    pub(crate) table: Rect,
    pub(crate) plan: Plan,
    /// The detail with its title's row and the column for its mark.
    pub(crate) detail: Rect,
    pub(crate) below: Rect,
}

impl Body {
    /// `None` until there is a document.
    pub(crate) fn of(app: &App) -> Option<Self> {
        let (cx, shown) = (app.cx()?, app.shown.as_ref()?);
        let frame = Frame::of(app.size);
        let (width, height) = app.size;
        let beside = width >= BESIDE;
        let mut list = frame.body;
        list.width = if beside { LIST } else { width };
        let intro = Rect {
            height: u16::from(cx.width >= Width::Full && shown.model.intro(&cx).is_some()),
            ..list
        };
        let under = down(list, intro.height);
        let rows = !shown.rows.is_empty();
        let deep = detail_rows(app.page, height);
        // A blank row, the title and the detail.
        let kept = if rows && !beside { deep + 2 } else { 0 };
        let free = under.height.saturating_sub(kept);
        let most = free.saturating_sub(shown.model.keeps(&cx, free));
        let (plan, taken) = table_in(app, &cx, shown, most);
        let table = Rect {
            height: taken,
            ..under
        };
        let detail = match (rows, beside) {
            (false, _) => Rect::default(),
            (true, true) => frame.beside(width),
            (true, false) => Rect {
                height: deep + 1,
                ..down(under, taken + 1)
            },
        };
        Some(Self {
            intro,
            table,
            plan,
            detail,
            below: down(under, taken + kept + 1),
        })
    }

    /// The room of the detail's lines, without its title.
    pub(crate) fn detail_room(&self) -> Room {
        Room {
            // The mark and a space stand before, and a column stays free at the right edge.
            width: if self.detail.x == 0 {
                self.detail.width.saturating_sub(INDENT + 1)
            } else {
                self.detail.width.saturating_sub(2)
            },
            rows: self.detail.height.saturating_sub(1),
        }
    }
}

/// The table in at most this many rows, and how many it takes.
fn table_in(app: &App, cx: &Cx<'_>, shown: &Shown, most: u16) -> (Plan, u16) {
    let (groups, at) = (shown.groups(), app.position());
    let plan = table::plan(&shown.sections, &groups, most, at, app.state().top);
    let taken = match shown.rows.is_empty() {
        true => table::without_rows(app, cx, shown).len(),
        false => plan.lines.len(),
    };
    let taken = u16::try_from(taken).map_or(most, |lines| lines.min(most));
    (plan, taken)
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

/// How many rows the detail has under its title. It depends on the page and the height alone, so
/// a move of the selection never moves the table.
pub(crate) fn detail_rows(page: Page, height: u16) -> u16 {
    let (small, large) = match page {
        Page::Now => (3, 6),
        Page::Runs => (3, 3),
        Page::Errors => (4, 13),
        Page::Speed => (3, 13),
        Page::Disk => (4, 16),
        Page::Improve => (4, 15),
        Page::Setup => (2, 4),
    };
    small + (large - small) * height.clamp(30, 40).saturating_sub(30) / 10
}

/// The room of an opened run: everything between the late line and the notice.
pub(crate) fn opened_room(size: (u16, u16)) -> Room {
    let area = Frame::of(size).opened;
    Room {
        width: area.width,
        rows: area.height,
    }
}

/// How many cells each column has: what it asks for, and the rest for the one that takes it.
/// Two spaces stand between columns.
pub(crate) fn widths(columns: &[Column], whole: u16) -> Vec<u16> {
    let between = 2 * u16::try_from(columns.len().saturating_sub(1)).unwrap_or(0);
    let cells = |rest: u16| {
        columns.iter().map(move |c| match c.size {
            Size::Cells(n) => n,
            Size::Rest => rest,
        })
    };
    let asked: u16 = cells(0).sum();
    cells(whole.saturating_sub(asked + between)).collect()
}
