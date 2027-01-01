//! The pages. A page turns the document into rows and lines and never sees the terminal: the
//! shell puts them on the screen, so every page looks alike and can be read as text in a test.

mod act;
mod activity;
mod analytics;
mod disk;
mod errors;
mod export;
pub(crate) mod graph;
pub(crate) mod improve;
mod integrations;
mod lists;
mod now;
pub(crate) mod opened;
pub(crate) mod projects;
pub(crate) mod quality;
pub(crate) mod ran;
pub(crate) mod recent;
pub(crate) mod runs;
pub(crate) mod said;
pub(crate) mod setup;
mod soon;
mod speed;
mod vulnerabilities;
mod which;
pub(crate) use act::{Copied, Enter};

use crate::analysis::Ask;
use crate::cx::{Cx, Gap};
use crate::model::worth::Ways;
use crate::theme::Role;
use crate::widgets::gap;
use ratatui::text::Line;
use said::{Hint, Tip};

/// The pages in the order of their digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Now,
    /// The newest runs of every project.
    Recent,
    Runs,
    Errors,
    Speed,
    Disk,
    /// Who runs fastgate and how often, by day, starter and project.
    Activity,
    Improve,
    /// What the public lists say of each project's packages.
    Vulnerabilities,
    /// Every setting in force here, with where it comes from. It changes nothing.
    InForce,
    /// What this machine lets fastgate do, and the settings kept for every project on it.
    Global,
    /// The settings the project in view keeps, for everyone who works on it.
    Project,
    /// The settings a person keeps for this checkout alone.
    Local,
    /// How to give a coding agent fastgate's skill.
    Integrations,
    /// One zip of the logs, records and settings, to send when fastgate goes wrong.
    Export,
    RemoteCi,
    /// Where the time and the machine went, and why.
    Analytics,
    SlopGuard,
    CodeQuality,
}

impl Page {
    /// In the order of the side menu, which the menu's arrows follow.
    pub const ALL: [Page; 19] = [
        Page::Now,
        Page::Recent,
        Page::Runs,
        Page::Errors,
        Page::Speed,
        Page::Disk,
        Page::Activity,
        Page::RemoteCi,
        Page::Analytics,
        Page::Improve,
        Page::Vulnerabilities,
        Page::SlopGuard,
        Page::CodeQuality,
        Page::InForce,
        Page::Global,
        Page::Project,
        Page::Local,
        Page::Export,
        Page::Integrations,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Now => "Now",
            Self::Recent => "Recent",
            Self::Runs => "Runs",
            Self::Errors => "Errors",
            Self::Speed => "Speed",
            Self::Disk => "Disk",
            Self::Activity => "Activity",
            Self::Improve => "Improve",
            Self::Vulnerabilities => "Vulnerabilities",
            Self::InForce => "In force",
            Self::Global => "Global",
            Self::Project => "Project",
            Self::Local => "Project local",
            Self::Integrations => "Integrations",
            Self::Export => "Export",
            Self::RemoteCi => "Remote CI",
            Self::Analytics => "Analytics",
            Self::SlopGuard => "AI slop guard",
            Self::CodeQuality => "Code quality",
        }
    }

    /// Its name in the text that one fastgate hands to the next. It is part of that text's format
    /// and never changes, so versions from before and after a page got its title of today open
    /// the same page for it. The page Activity was called Analytics once, so the page Analytics
    /// of today has a name that no older version knows as another page.
    pub(crate) fn handed_name(self) -> &'static str {
        match self {
            Self::Activity => "Analytics",
            Self::Analytics => "Analyzer",
            Self::SlopGuard => "Slop guard",
            _ => self.title(),
        }
    }

    /// Its name in the side menu, which has 15 cells for it, and fewer beside a count.
    pub(crate) fn menu_name(self) -> &'static str {
        match self {
            Self::Vulnerabilities => "Vulnerable",
            _ => self.title(),
        }
    }

    /// What the page answers.
    pub(crate) fn question(self) -> &'static str {
        match self {
            Self::Now => "What is running, and why is something waiting?",
            Self::Recent => "What ran last, in every project?",
            Self::Runs => "How did each run go, and where did its time go?",
            Self::Errors => "What fails, how often, and since when?",
            Self::Speed => "What is slow, and is it getting slower?",
            Self::Disk => "What takes space and what writes to disk?",
            Self::Activity => "Who runs fastgate, how often, and what?",
            Self::Improve => "What should I change first?",
            Self::Vulnerabilities => "Which packages have a known vulnerability?",
            Self::Global => "What may fastgate use on this machine?",
            Self::Project => "What does this project set for everyone?",
            Self::Local => "What do you set for yourself here?",
            Self::InForce => "What is in force here, and who set it?",
            Self::Integrations => "How do my coding agents learn fastgate?",
            Self::Export => "What do I send when fastgate goes wrong?",
            Self::RemoteCi => "Where else will these checks run?",
            Self::Analytics => "Where did the time go, and why?",
            Self::SlopGuard => "Is agent-written code getting worse?",
            Self::CodeQuality => "Is the code easy to read and well divided?",
        }
    }

    /// The part of the page's width that the list takes beside the detail, in percent.
    pub(crate) fn split(self) -> u16 {
        match self {
            // The setup pages are lists alone, across the whole page.
            page if page.is_setup() => 100,
            Self::Now => 52,
            _ => 55,
        }
    }

    /// The cells inside its box the page's list needs for its core columns. The detail stands
    /// beside the list only where the list keeps them, and goes under it where it does not.
    /// Now, Disk and Activity have a narrow form made to stand beside the detail, which says what
    /// the form leaves out, so they need no more than a list beside it always has.
    pub(crate) fn least_list(self) -> u16 {
        match self {
            Self::Runs => runs::least_list(),
            Self::Errors => errors::least_list(),
            Self::Speed => speed::least_list(),
            Self::Improve => improve::least_list(),
            Self::CodeQuality => 64,
            _ => 0,
        }
    }

    /// The setup pages, which show settings, not what happened, so they have no days.
    pub(crate) fn is_setup(self) -> bool {
        matches!(
            self,
            Self::Global
                | Self::Project
                | Self::Local
                | Self::InForce
                | Self::Integrations
                | Self::Export
        )
    }

    /// Whether the page is still a plan: it says what it will show, and has no rows, no numbers,
    /// no days and no filter.
    pub(crate) fn is_soon(self) -> bool {
        soon::plan(self).is_some()
    }

    /// Whether `t` changes the days.
    pub(crate) fn has_range(self) -> bool {
        matches!(
            self,
            Self::Runs
                | Self::Errors
                | Self::Speed
                | Self::Disk
                | Self::Activity
                | Self::Analytics
                | Self::CodeQuality
        )
    }

    /// Whether the page lists projects first and shows the rows of one once it is opened.
    pub(crate) fn has_projects(self) -> bool {
        matches!(
            self,
            Self::Runs
                | Self::Errors
                | Self::Speed
                | Self::Disk
                | Self::Activity
                | Self::Analytics
                | Self::Improve
                | Self::CodeQuality
                | Self::Vulnerabilities
        )
    }

    /// Whether what it opens is told in tabs.
    pub(crate) fn has_tabs(self) -> bool {
        matches!(self, Self::Activity | Self::Analytics | Self::CodeQuality)
    }

    /// Whether the page shows every run, whatever the other pages leave out. It has no filter line
    /// that could say what is left out.
    pub(crate) fn shows_every_run(self) -> bool {
        matches!(self, Self::Now | Self::Recent)
    }

    /// Whether `n` leaves narrowed runs out on this page. Analytics and Improve count every run,
    /// as their commands do; Now and Recent show every run.
    pub(crate) fn leaves_out_narrowed(self) -> bool {
        self.has_range() && !matches!(self, Self::Analytics | Self::CodeQuality)
    }

    /// Its place, from 0.
    pub(crate) fn place(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    /// The digit that opens it, in the order of the side menu. A page past the ninth or coming
    /// soon has none, because `0` beside a name reads as a count; Tab and a click reach it. Nor
    /// have Analytics and Vulnerabilities, which a person opens seldom.
    pub(crate) fn key(self) -> Option<char> {
        Some(match self {
            Page::Now => '1',
            Page::Recent => '2',
            Page::Runs => '3',
            Page::Errors => '4',
            Page::Speed => '5',
            Page::Disk => '6',
            Page::Activity => '7',
            Page::Improve => '8',
            Page::InForce => '9',
            Page::Vulnerabilities
            | Page::Global
            | Page::Project
            | Page::Local
            | Page::Export
            | Page::Integrations
            | Page::RemoteCi
            | Page::Analytics
            | Page::SlopGuard
            | Page::CodeQuality => {
                return None;
            }
        })
    }

    /// The page this many places on, round the end.
    pub(crate) fn turned(self, by: i8) -> Self {
        let at = i8::try_from(self.place()).unwrap_or(0) + by;
        let at = at.rem_euclid(Self::ALL.len() as i8);
        Self::ALL[usize::try_from(at).unwrap_or(0)]
    }
}

/// How many findings on Vulnerabilities the menu points at.
pub(crate) fn vulnerable(cx: &Cx<'_>) -> Result<usize, Gap> {
    vulnerabilities::needs_a_look(cx)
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
    /// The box whose first listed row is selected until a person picks one, however the rows are
    /// sorted and whichever are found. `None`: the row of [`lead`](Self::lead).
    fn lead_box(&self) -> Option<usize> {
        None
    }
    /// Whether there are [`tiles`](Self::tiles), which the layout asks without making them.
    fn tiled(&self) -> bool {
        true
    }
    /// Four at `Width::Compact`, else five. Improve has four at every width.
    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile>;
    /// One per group, in group order.
    fn sections(&self, cx: &Cx<'_>) -> Vec<Section>;
    /// The heading a row stands under inside its box, drawn over the first row that has it. Only
    /// the settings pages, which scroll as a whole, draw them.
    fn heading(&self, _at: usize) -> Option<&'static str> {
        None
    }
    /// One line for each column drawn, those of the row's section. Called only for rows on the
    /// screen.
    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>>;
    /// In place of the table when there is no row: what would fill it and the command that does.
    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>>;
    /// The page's last items are a window of a longer list that the store found and ordered, so
    /// they are listed as they are. `None` when the items are the whole list.
    fn paged(&self) -> Option<Paged> {
        None
    }
    /// The end of "… 5 more". Empty, or such as ", all passing now".
    fn more(&self, _cx: &Cx<'_>, _hidden: &[usize]) -> String {
        String::new()
    }
    /// Whether the detail says everything in a box it can scroll in, given [`Room::ALL`] rows.
    /// In any other box it says what is most important first, in the rows there are.
    fn tells_all(&self) -> bool {
        false
    }
    /// What this row says of itself where the mouse is over one of its columns.
    fn tip(&self, _cx: &Cx<'_>, _at: usize, _column: &str) -> Option<Tip> {
        None
    }
    /// At most `room.rows` lines, most important first. The title is not counted.
    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail;
    /// A box in place of a list that has no row while another has, with why. Now, Recent and Runs
    /// have one: their runs that ended come from the store, and what runs from the queue.
    fn instead(&self, _cx: &Cx<'_>) -> Option<Detail> {
        None
    }
    /// The box under the list, when the detail stands beside it. Only Now has one.
    fn below(&self, _cx: &Cx<'_>, _room: Room) -> Option<Detail> {
        None
    }
    /// How many rows that box takes, its edges included.
    fn below_rows(&self, _cx: &Cx<'_>) -> u16 {
        0
    }
    /// The box across the page right under the key numbers, with sums of its own: what Disk says
    /// was written and saved.
    fn over(&self, _cx: &Cx<'_>, _room: Room) -> Option<Detail> {
        None
    }
    /// How many rows that box takes, its edges included: with all it can say, and with the least.
    fn over_rows(&self, _cx: &Cx<'_>) -> [u16; 2] {
        [0; 2]
    }
    /// The box across the page over the list, which marks the selected row: Activity's graphs.
    fn graph(&self, _cx: &Cx<'_>, _room: Room, _at: Option<usize>) -> Option<Detail> {
        None
    }
    /// How many rows that box takes, its edges included.
    fn graph_rows(&self, _cx: &Cx<'_>) -> u16 {
        0
    }
    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter;
    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied;
    /// A command for the whole page, even when the selected days have no rows.
    fn page_command(&self) -> Option<&str> {
        None
    }
    /// The ID of the run that the row's detail is about, which `i` copies.
    fn run_id(&self, _cx: &Cx<'_>, _at: usize) -> Option<String> {
        None
    }
    /// The status the row's suggestion takes next on `x`, or why it has none. Only Improve's
    /// stored suggestions have one.
    fn mark(&self, _cx: &Cx<'_>, _at: usize) -> Result<Mark, String> {
        Err("This page has no statuses to set.".into())
    }
    /// The ways to change what the row names, which Tab goes through. Only Improve's rows have some.
    fn ways(&self, _at: usize) -> Ways {
        Ways::default()
    }
    /// The run the row came from, which `o` and the detail's open button show on the Runs page.
    /// `None` where a row has none, or its run is no longer listed.
    fn linked_run(&self, _cx: &Cx<'_>, _at: usize) -> Option<String> {
        None
    }
    /// The command that turns on what the row says is off. The view runs it where the person is.
    fn repair(&self, _cx: &Cx<'_>, _at: usize) -> Option<String> {
        None
    }
    /// Whether the list can show a part of its rows alone: the warnings, or what is ignored.
    fn sets_apart(&self) -> bool {
        false
    }
    /// What `?` says of the selected row: each unknown with its reason, each estimate's working.
    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)>;
}

/// The status that asks why.
pub(crate) const IGNORED: &str = "ignored";

/// A status to set on one project's tracked suggestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mark {
    pub(crate) project: String,
    pub(crate) key: String,
    /// As the program takes it, such as `in-progress`. `ignored` asks for a reason first.
    pub(crate) status: &'static str,
}

/// A row's identity. It starts with its kind, such as `run:`, so two kinds never meet.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RowKey(pub(crate) String);

const SETTING: &str = "setting:";
const FILE: &str = "file:";
const PROJECT: &str = "project:";
const OPENS: &str = "opens:";
const ALL: &str = "opens-all";

impl RowKey {
    /// Speed's rows, which Improve opens.
    pub(crate) fn target(project: &str, kind: &str, target: &str) -> Self {
        // No name holds this sign, so `a` with `b c` is not `a b` with `c`.
        Self(format!("target:{project}\u{1f}{kind}\u{1f}{target}"))
    }

    /// A setting's row.
    pub(crate) fn setting(key: &str) -> Self {
        Self(format!("{SETTING}{key}"))
    }

    /// The setting this row is, when it is one.
    pub(crate) fn as_setting(&self) -> Option<&str> {
        self.0.strip_prefix(SETTING)
    }

    /// The row of a project that can be chosen for a removal.
    pub(crate) fn project(id: &str) -> Self {
        Self(format!("{PROJECT}{id}"))
    }

    pub(crate) fn as_project(&self) -> Option<&str> {
        self.0.strip_prefix(PROJECT)
    }

    /// The row of a project that opens it.
    pub(crate) fn opens(id: &str) -> Self {
        Self(format!("{OPENS}{id}"))
    }

    /// The row that opens every project as one. It keeps its place on top, however the projects
    /// are sorted.
    pub(crate) fn opens_all() -> Self {
        Self(ALL.into())
    }

    pub(crate) fn is_all(&self) -> bool {
        self.0 == ALL
    }

    /// The row of a list of projects that opens the page this deep.
    pub(crate) fn opens_at(depth: &crate::model::scope::Depth) -> Option<Self> {
        use crate::model::scope::Depth;
        match depth {
            Depth::Projects => None,
            Depth::One(id) => Some(Self::opens(id)),
            Depth::All => Some(Self::opens_all()),
        }
    }

    /// Whether the row is a project, their sum, or what chooses and removes them.
    pub(crate) fn is_of_projects(&self) -> bool {
        self.0.starts_with(PROJECT) || self.0.starts_with("projects:")
    }

    /// The sum under the projects.
    pub(crate) fn projects_sum() -> Self {
        Self("projects:sum".into())
    }

    /// The row that shows what removing the chosen projects takes.
    pub(crate) fn remove_projects() -> Self {
        Self("projects:remove".into())
    }

    /// A config file's row, which opens the file's text.
    pub(crate) fn file(path: &str) -> Self {
        Self(format!("{FILE}{path}"))
    }

    /// The config file this row is, when it is one.
    pub(crate) fn as_file(&self) -> Option<&str> {
        self.0.strip_prefix(FILE)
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

/// Where a page's items stand in the longer list they are a window of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Paged {
    /// The page's item that the window starts at. Those before it are no part of the list: what
    /// runs and waits over the runs that ended.
    pub(crate) from: usize,
    /// How many rows the whole list has.
    pub(crate) total: usize,
    /// How many it would have without the words to find.
    pub(crate) all: usize,
    /// The place of the window's first item in it.
    pub(crate) offset: usize,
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

/// A key number. The frame gives it its width from its words.
#[derive(Clone)]
pub(crate) struct Tile {
    pub(crate) label: String,
    pub(crate) value: Line<'static>,
    pub(crate) context: Line<'static>,
}

/// The value and the context of a tile.
pub(crate) type Told = (Line<'static>, Line<'static>);
/// What a tile says, from the page's rows and its sums, in so many cells.
pub(crate) type Tell<R, S> = fn(&Cx<'_>, &[R], &S, usize) -> Told;
/// A tile's label, its width and what it says.
pub(crate) type Part<R, S> = (&'static str, u16, Tell<R, S>);

/// The page's key numbers. Without the sums each says why.
pub(crate) fn tiles<R, S>(
    cx: &Cx<'_>,
    rows: &[R],
    sums: &Result<S, Gap>,
    parts: &[Part<R, S>],
) -> Vec<Tile> {
    let told = |(_, width, tell): &Part<R, S>| match sums {
        Ok(sums) => tell(cx, rows, sums, usize::from(width - 2)),
        Err(missing) => (Line::from(gap(cx.theme, missing)), Line::default()),
    };
    let heads: Vec<(&str, u16)> = parts.iter().map(|(l, w, _)| (*l, *w)).collect();
    Tile::row(&heads, parts.iter().map(told))
}

/// The [`tiles`] of the first set where the row holds them at their own widths, else those of the
/// second, which each take an even share of a row that does not hold them either: the frame draws
/// it so.
pub(crate) fn fitted<R, S>(
    cx: &Cx<'_>,
    rows: &[R],
    sums: &Result<S, Gap>,
    sets: [impl AsRef<[Part<R, S>]>; 2],
) -> Vec<Tile> {
    let [wide, small] = sets.each_ref().map(AsRef::as_ref);
    let holds = |set: &[Part<R, S>]| cx.tiles_hold(&set.iter().map(|p| p.1).collect::<Vec<_>>());
    if let Some(set) = [wide, small].into_iter().find(|set| holds(set)) {
        return tiles(cx, rows, sums, set);
    }
    let even = cx.even_tile(small.len() as u16);
    let even = small.iter().map(|&(label, _, tell)| (label, even, tell));
    tiles(cx, rows, sums, &even.collect::<Vec<_>>())
}

impl Tile {
    /// One tile for each label. The widths the words were told in are the page's own.
    pub(crate) fn row(heads: &[(&str, u16)], told: impl IntoIterator<Item = Told>) -> Vec<Self> {
        let tile = |((label, _), (value, context)): (&(&str, u16), Told)| Self {
            label: (*label).to_owned(),
            value,
            context,
        };
        heads.iter().zip(told).map(tile).collect()
    }
}

/// One box of the list.
pub(crate) struct Section {
    /// On the box's top edge.
    pub(crate) title: Option<String>,
    /// Draw the column heads.
    pub(crate) head: bool,
    /// It spans the whole page above the list and the detail, as Now's running rows do.
    pub(crate) wide: bool,
    /// At the right of the top edge while every row is in view, such as a count.
    pub(crate) note: Option<Line<'static>>,
    /// What the list leaves out, said at the right of the top edge however many rows are in view.
    pub(crate) left_out: Option<String>,
    pub(crate) columns: Vec<Column>,
    /// At most this part of the list, in percent, while a box after it needs the rows.
    pub(crate) share: Option<u16>,
    /// At most so many rows are in view, and the last row, their sum, always is. For a box on a
    /// page that scrolls as a whole.
    pub(crate) limit: Option<usize>,
}

/// The column with the mark that says whether a row is chosen, which a click changes.
pub(crate) const CHOSEN: &str = "chosen";

impl Section {
    pub(crate) fn at_most(self, rows: usize) -> Self {
        Self {
            limit: Some(rows),
            ..self
        }
    }

    /// Spanning the page.
    pub(crate) fn wide(self) -> Self {
        Self { wide: true, ..self }
    }

    pub(crate) fn new(title: Option<String>, head: bool, columns: Vec<Column>) -> Self {
        Self {
            title,
            head,
            wide: false,
            note: None,
            left_out: None,
            columns,
            share: None,
            limit: None,
        }
    }
}

/// The columns a table drew, and the cells each has.
#[derive(Clone, Copy)]
pub(crate) struct Drawn<'a> {
    pub(crate) columns: &'a [Column],
    pub(crate) widths: &'a [u16],
}

impl Drawn<'_> {
    pub(crate) fn has(self, name: &str) -> bool {
        self.columns.iter().any(|c| c.name == name)
    }

    /// The line `cell` gives for each column, from its name and its cells.
    pub(crate) fn row(self, cell: impl Fn(&str, u16) -> Line<'static>) -> Vec<Line<'static>> {
        let drawn = self.columns.iter().zip(self.widths);
        drawn.map(|(c, width)| cell(c.name, *width)).collect()
    }
}

#[derive(Clone)]
pub(crate) struct Column {
    /// What a sort calls it.
    pub(crate) name: &'static str,
    pub(crate) head: String,
    pub(crate) size: Size,
    pub(crate) side: Side,
    /// It holds bars, so its head says what their colours mean where that fits.
    pub(crate) bars: bool,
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
            bars: false,
        }
    }

    pub(crate) fn of_bars(self) -> Self {
        Self { bars: true, ..self }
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

impl Room {
    /// The rows of a box that scrolls: more than any page fills.
    pub(crate) const ALL: u16 = 10_000;

    /// Whether the box scrolls, so that nothing has to give way.
    pub(crate) fn scrolls(self) -> bool {
        self.rows > Self::ALL / 2
    }
}

/// A box of lines: `title` on its top edge, `right` at the right of it.
#[derive(Default)]
pub(crate) struct Detail {
    pub(crate) title: Line<'static>,
    pub(crate) right: Line<'static>,
    pub(crate) lines: Vec<Line<'static>>,
    /// What stands under them in the rows that they leave, a heading first and as many of the
    /// others as fit.
    pub(crate) spare: Vec<Line<'static>>,
    /// What the mouse reads in them.
    pub(crate) hints: Vec<Hint>,
}

impl Detail {
    /// The box of the selected row: titled `Details` on every page, with the row's state in
    /// `right`. What a page used to put in a title stands in its first lines.
    pub(crate) fn details(right: Line<'static>, lines: Vec<Line<'static>>) -> Self {
        Self {
            title: Line::raw(crate::widgets::details::TITLE),
            right,
            lines,
            ..Self::default()
        }
    }

    /// As [`Self::details`] for a row that the box names first, in bold, with `lines` under it in
    /// the rows there are.
    pub(crate) fn named(
        cx: &Cx<'_>,
        name: &str,
        right: impl Into<String>,
        lines: Vec<Line<'static>>,
        room: Room,
    ) -> Self {
        let mut all = crate::widgets::details::lead(cx.theme, name, room.width);
        all.extend(lines);
        all.truncate(usize::from(room.rows));
        Self::details(Line::from(cx.theme.span(Role::Dim, right)), all)
    }

    /// As [`Self::details`], with what the mouse reads in the lines.
    pub(crate) fn said(right: Line<'static>, said: said::Said) -> Self {
        Self {
            hints: said.hints,
            ..Self::details(right, said.lines)
        }
    }

    /// A box with its own title: a pop-up over a setup page's row, or a box that sums up rather
    /// than tells of a row, such as Activity's "What stands out". The Details box beside or under
    /// a list draws only its fixed title, so a page's detail for that box is made with
    /// [`Self::details`], [`Self::named`] or [`Self::said`]; a test build stops on any other.
    pub(crate) fn titled(
        cx: &Cx<'_>,
        title: impl Into<String>,
        right: impl Into<String>,
        lines: Vec<Line<'static>>,
    ) -> Self {
        Self {
            title: Line::raw(title.into()),
            right: Line::from(cx.theme.span(Role::Dim, right)),
            lines,
            ..Self::default()
        }
    }
}

pub(crate) fn model(page: Page, cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    match page {
        Page::Now => now::model(cx),
        // These two list the projects themselves, each with more than a table of them.
        Page::Disk => disk::model(cx),
        Page::Vulnerabilities => vulnerabilities::model(cx),
        _ if cx.lists_projects() => projects::model(cx),
        Page::Recent => recent::model(cx),
        Page::Runs => runs::model(cx),
        Page::Errors => errors::model(cx),
        Page::Speed => speed::model(cx),
        Page::Improve => improve::model(cx),
        Page::Global => setup::model(cx, setup::Shelf::Machine),
        Page::Project => setup::model(cx, setup::Shelf::Project),
        Page::Local => setup::model(cx, setup::Shelf::Local),
        Page::InForce => setup::model(cx, setup::Shelf::All),
        Page::Activity => activity::model(cx),
        Page::Integrations => integrations::model(cx),
        Page::Export => export::model(cx),
        Page::Analytics => analytics::model(cx),
        Page::CodeQuality => quality::model(cx),
        Page::RemoteCi | Page::SlopGuard => soon::model(page),
    }
}

/// What the page needs of `fastgate analyze` or `fastgate improve`, if anything.
pub(crate) fn asks(page: Page, cx: &Cx<'_>) -> Option<Ask> {
    match page {
        // The list of projects is made of the sums that Activity has.
        Page::Analytics | Page::CodeQuality if cx.lists_projects() => None,
        Page::Analytics => Some(analytics::asks(cx)),
        Page::CodeQuality => quality::ask(cx).ok(),
        Page::Improve => Some(improve::asks(cx)),
        _ => None,
    }
}
