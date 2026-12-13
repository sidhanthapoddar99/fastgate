//! The pages. A page turns the document into rows and lines and never sees the terminal: the
//! shell puts them on the screen, so every page looks alike and can be read as text in a test.

mod act;
mod disk;
mod errors;
pub(crate) mod improve;
mod now;
pub(crate) mod opened;
mod runs;
mod setup;
mod speed;
pub(crate) use act::{Copied, Enter};

use crate::cx::{Cx, Gap};
use crate::theme::Role;
use crate::widgets::gap;
use ratatui::text::Line;

/// The pages in the order of their digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Now,
    Runs,
    Errors,
    Speed,
    Disk,
    Improve,
    Setup,
}

impl Page {
    pub const ALL: [Page; 7] = [
        Page::Now,
        Page::Runs,
        Page::Errors,
        Page::Speed,
        Page::Disk,
        Page::Improve,
        Page::Setup,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Now => "Now",
            Self::Runs => "Runs",
            Self::Errors => "Errors",
            Self::Speed => "Speed",
            Self::Disk => "Disk",
            Self::Improve => "Improve",
            Self::Setup => "Setup",
        }
    }

    /// What the page answers.
    pub(crate) fn question(self) -> &'static str {
        match self {
            Self::Now => "What is running, and why is something waiting?",
            Self::Runs => "How did each run go, and where did its time go?",
            Self::Errors => "What fails, how often, and since when?",
            Self::Speed => "What is slow, and is it getting slower?",
            Self::Disk => "What writes to my disk, and how much?",
            Self::Improve => "What should I change first?",
            Self::Setup => "What is fastgate using here?",
        }
    }

    /// Whether `t` means something: Runs, Errors, Speed and Disk.
    pub(crate) fn has_range(self) -> bool {
        matches!(self, Self::Runs | Self::Errors | Self::Speed | Self::Disk)
    }

    /// Its place, from 0.
    pub(crate) fn place(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    /// The page this many places on, round the end.
    pub(crate) fn turned(self, by: i8) -> Self {
        let at = i8::try_from(self.place()).unwrap_or(0) + by;
        let at = at.rem_euclid(Self::ALL.len() as i8);
        Self::ALL[usize::try_from(at).unwrap_or(0)]
    }
}

/// What a page says once, when it is made.
pub(crate) struct Fixed {
    /// Every row in the page's own order, groups one after the other.
    pub(crate) items: Vec<Item>,
    /// What `s` steps through. Empty: no sorting.
    pub(crate) sorts: &'static [Sort],
    /// The page's own words for `?`, and the line under "About this page".
    pub(crate) words: &'static [(&'static str, &'static str)],
    pub(crate) about: &'static str,
}

/// What the open page shows. Made again for each document and each change of project, range or
/// page, never while drawing. `at` is always a place in [`Fixed::items`].
pub(crate) trait PageModel {
    /// The row that is selected until a person picks one.
    fn lead(&self) -> usize {
        0
    }
    /// Four at `Width::Compact`, else five. Improve has four at every width.
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile>;
    /// One line above the table, from `Width::Full` up.
    fn intro(&self, _cx: &Cx<'_>) -> Option<Line<'static>> {
        None
    }
    /// One per group, in group order.
    fn sections(&self, cx: &Cx<'_>) -> Vec<Section>;
    /// One line per column of the row's section. Called only for rows on the screen.
    fn row(&self, cx: &Cx<'_>, at: usize, widths: &[u16]) -> Vec<Line<'static>>;
    /// In place of the table when there is no row: what would fill it and the command that does.
    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>>;
    /// The end of "… 5 more". Empty, or such as ", all passing now".
    fn more(&self, _cx: &Cx<'_>, _hidden: &[usize]) -> String {
        String::new()
    }
    /// At most `room.rows` lines, most important first. The title is not counted.
    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail;
    /// How many of the `free` rows the table leaves to what stands under the detail. Only Now has
    /// something there.
    fn keeps(&self, _cx: &Cx<'_>, _free: u16) -> u16 {
        0
    }
    /// What fills the page under the detail. Only Now has it.
    fn below(&self, _cx: &Cx<'_>, _room: Room) -> Vec<Line<'static>> {
        Vec::new()
    }
    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter;
    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied;
    /// What `?` says of the selected row: each unknown with its reason, each estimate's working.
    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)>;
}

/// A row's identity. It starts with its kind, such as `run:`, so two kinds never meet.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RowKey(pub(crate) String);

const SETTING: &str = "setting:";

impl RowKey {
    /// Speed's rows, which Improve opens.
    pub(crate) fn target(project: &str, kind: &str, target: &str) -> Self {
        // No name holds this sign, so `a` with `b c` is not `a b` with `c`.
        Self(format!("target:{project}\u{1f}{kind}\u{1f}{target}"))
    }

    /// A setting's row. While it is selected, what the setting does is asked for.
    pub(crate) fn setting(key: &str) -> Self {
        Self(format!("{SETTING}{key}"))
    }

    /// The setting this row is, when it is one.
    pub(crate) fn as_setting(&self) -> Option<&str> {
        self.0.strip_prefix(SETTING)
    }
}

pub(crate) struct Item {
    pub(crate) key: RowKey,
    /// Sorting and finding stay inside a group.
    pub(crate) group: usize,
    /// What find looks in, in lower case: what the row shows, and more where a page says so.
    pub(crate) find: String,
    /// One per [`Fixed::sorts`].
    pub(crate) vals: Vec<Val>,
}

/// `head` is the column's name, whose head gets the mark while the rows are sorted by it.
pub(crate) struct Sort {
    pub(crate) head: &'static str,
    pub(crate) largest_first: bool,
}

impl Sort {
    pub(crate) const fn up(head: &'static str) -> Self {
        Self {
            head,
            largest_first: false,
        }
    }

    pub(crate) const fn down(head: &'static str) -> Self {
        Self {
            head,
            largest_first: true,
        }
    }
}

/// `Missing` sorts last in both directions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Val {
    Num(u64),
    Text(String),
    Missing,
}

/// A key number. `width` is how far the next one starts, and its texts stay 2 columns short.
#[derive(Clone)]
pub(crate) struct Tile {
    pub(crate) label: String,
    pub(crate) value: Line<'static>,
    pub(crate) context: Line<'static>,
    pub(crate) width: u16,
}

/// The value and the context of a tile.
pub(crate) type Told = (Line<'static>, Line<'static>);
/// What a tile says, from the page's rows and its sums, in so many cells.
pub(crate) type Tell<R, S> = fn(&Cx<'_>, &[R], &S, usize) -> Told;

/// The page's key numbers. Without the sums each says why.
pub(crate) fn tiles<R, S>(
    cx: &Cx<'_>,
    rows: &[R],
    sums: &Result<S, Gap>,
    parts: &[(&str, u16, Tell<R, S>)],
) -> Vec<Tile> {
    let told = |(_, width, tell): &(&str, u16, Tell<R, S>)| match sums {
        Ok(sums) => tell(cx, rows, sums, usize::from(width - 2)),
        Err(missing) => (Line::from(gap(cx.theme, missing)), Line::default()),
    };
    let heads: Vec<(&str, u16)> = parts.iter().map(|(l, w, _)| (*l, *w)).collect();
    Tile::row(&heads, parts.iter().map(told))
}

impl Tile {
    /// One tile for each label with its width.
    pub(crate) fn row(heads: &[(&str, u16)], told: impl IntoIterator<Item = Told>) -> Vec<Self> {
        let tile = |((label, width), (value, context)): (&(&str, u16), Told)| Self {
            label: (*label).to_owned(),
            value,
            context,
            width: *width,
        };
        heads.iter().zip(told).map(tile).collect()
    }
}

pub(crate) struct Section {
    pub(crate) title: Option<String>,
    /// Draw the column heads. A section with a title or a head gets a blank row before it.
    pub(crate) head: bool,
    /// Its rows stay on the screen, under "… 5 more".
    pub(crate) pinned: bool,
    pub(crate) columns: Vec<Column>,
}

impl Section {
    /// The page's one list, with its column heads.
    pub(crate) fn list(columns: Vec<Column>) -> Self {
        Self::new(None, true, columns)
    }

    pub(crate) fn new(title: Option<String>, head: bool, columns: Vec<Column>) -> Self {
        Self {
            title,
            head,
            pinned: false,
            columns,
        }
    }
}

pub(crate) struct Column {
    /// What a sort calls it.
    pub(crate) name: &'static str,
    pub(crate) head: String,
    pub(crate) size: Size,
    pub(crate) side: Side,
}

/// Exactly one `Rest` in a section. It takes what the others leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Size {
    Cells(u16),
    Rest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Left,
    Right,
}

impl Column {
    pub(crate) fn left(head: &'static str, cells: u16) -> Self {
        Self::new(head, Size::Cells(cells), Side::Left)
    }

    pub(crate) fn right(head: &'static str, cells: u16) -> Self {
        Self::new(head, Size::Cells(cells), Side::Right)
    }

    pub(crate) fn rest(head: &'static str) -> Self {
        Self::new(head, Size::Rest, Side::Left)
    }

    fn new(name: &'static str, size: Size, side: Side) -> Self {
        Self {
            name,
            head: name.to_owned(),
            size,
            side,
        }
    }

    /// The head, where it says more than the name, such as a unit.
    pub(crate) fn headed(self, head: impl Into<String>) -> Self {
        let head = head.into();
        Self { head, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Room {
    pub(crate) width: u16,
    pub(crate) rows: u16,
}

/// `title` gets the `▌` from the shell. `right` stands at the right edge of the title's row.
#[derive(Default)]
pub(crate) struct Detail {
    pub(crate) title: Line<'static>,
    pub(crate) right: Line<'static>,
    pub(crate) lines: Vec<Line<'static>>,
}

impl Detail {
    pub(crate) fn new(
        cx: &Cx<'_>,
        title: impl Into<String>,
        right: impl Into<String>,
        lines: Vec<Line<'static>>,
    ) -> Self {
        Self {
            title: Line::raw(title.into()),
            right: Line::from(cx.theme.span(Role::Dim, right)),
            lines,
        }
    }
}

pub(crate) fn model(page: Page, cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    match page {
        Page::Now => now::model(cx),
        Page::Runs => runs::model(cx),
        Page::Errors => errors::model(cx),
        Page::Speed => speed::model(cx),
        Page::Disk => disk::model(cx),
        Page::Improve => improve::model(cx),
        Page::Setup => setup::model(cx),
    }
}
