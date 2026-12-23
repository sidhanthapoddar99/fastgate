//! The sections of the table and their columns at each width.

use super::{Now, Row};
use crate::cx::{Cx, Gap, Width};
use crate::fmt;
use crate::model::runs::run_name;
use crate::pages::{Column, Section};
use crate::say::starter;

/// The sections in their order on the screen.
pub(super) const RUNNING: usize = 0;
pub(super) const WAITING: usize = 1;
/// One row that says why the queue is not known.
pub(super) const UNREAD: usize = 2;
pub(super) const ENDED: usize = 3;

pub(super) fn sections(now: &Now, cx: &Cx<'_>) -> Vec<Section> {
    let names = Names::of(now, cx);
    let idle = !now.has(RUNNING) && !now.has(WAITING);
    vec![
        Section::new(Some("Running".into()), true, running(cx, &names)).wide(),
        Section::new(Some("Waiting".into()), true, waiting(cx.page, &names)).wide(),
        Section::new(
            Some("What runs now is unknown".into()),
            false,
            vec![Column::rest("")],
        )
        .wide(),
        Section::new(Some(title(now, cx, idle)), true, ended(cx, &names)),
    ]
}

/// What stands over the runs that ended. Without a row above, it is the answer of the page.
fn title(now: &Now, cx: &Cx<'_>, idle: bool) -> String {
    let nothing = match &now.gap {
        _ if !idle => return "Last finished".into(),
        Some(Gap::Reading) => "Reading the queue…".into(),
        Some(_) => return "Last finished".into(),
        None => nothing(cx),
    };
    format!("{nothing} These finished last")
}

/// The list of runs that ended has no room for more than its names, its time and when.
pub(super) fn narrow(cx: &Cx<'_>) -> bool {
    cx.list < 100
}

/// A narrow list of runs that ended with room for the worktree too.
pub(super) fn roomy(cx: &Cx<'_>) -> bool {
    cx.list >= 60
}

/// `Nothing is running.`
pub(super) fn nothing(cx: &Cx<'_>) -> String {
    match &cx.scope.project {
        Some(id) => format!("Nothing of {} is running.", cx.facts.names.project(id)),
        None => "Nothing is running.".into(),
    }
}

/// The cells of the state and of the three names. A longer name takes more room, up to a limit,
/// and every box has the same, so their columns stand under each other.
pub(super) struct Names {
    /// One cell for the sign alone, more when a run is stuck and says so.
    state: u16,
    project: u16,
    target: u16,
    tree: u16,
    /// The longest time left of a running row.
    left: u16,
}

impl Names {
    fn of(now: &Now, cx: &Cx<'_>) -> Self {
        let mut longest = [0; 3];
        let mut left = 0;
        let mut stuck = false;
        let names = &cx.facts.names;
        for row in (0..now.places.len()).filter_map(|at| now.at(cx, at)) {
            let (project, target, tree) = match row {
                Row::Run(r) => {
                    stuck |= !r.holder_alive;
                    left = super::cells::run::left_cells(cx, r).max(left);
                    (&r.project, r.target.clone(), r.worktree.to_string_lossy())
                }
                Row::Wait(w) => (&w.project, w.target.clone(), w.worktree.to_string_lossy()),
                Row::Ended(r) => (&r.project, run_name(r), r.worktree.as_str().into()),
                Row::Unread(_) => continue,
            };
            let texts = [names.project(project), target, names.worktree(&tree)];
            for (longest, text) in longest.iter_mut().zip(texts) {
                *longest = fmt::cells(&text).max(*longest);
            }
        }
        let [project, target, tree] = longest.map(|n| u16::try_from(n).unwrap_or(u16::MAX));
        // The project's name stands after its dot.
        let project = project.saturating_add(2);
        // `slot-12` cut to six cells would name another slot.
        let (project, target, tree) = match cx.page {
            Width::Compact => (project.clamp(9, 11), target.clamp(8, 10), tree.clamp(6, 8)),
            Width::Full => (
                project.clamp(10, 14),
                target.clamp(8, 14),
                tree.clamp(8, 10),
            ),
            Width::Wide => (
                project.clamp(10, 20),
                target.clamp(8, 22),
                tree.clamp(8, 16),
            ),
        };
        Self {
            state: if stuck { 7 } else { 1 },
            project,
            target,
            tree,
            left: u16::try_from(left).unwrap_or(u16::MAX),
        }
    }

    /// The state, the names, and who started it where there is room.
    fn named(&self, width: Width, heads: bool) -> Vec<Column> {
        let head = |h: &'static str| if heads { h } else { "" };
        let tree = if width == Width::Compact {
            "Where"
        } else {
            "Worktree"
        };
        let mut columns = vec![
            Column::left("", self.state),
            Column::left(head("Project"), self.project),
            Column::left(head("Target"), self.target),
            Column::left(head(tree), self.tree),
        ];
        if width > Width::Compact {
            columns.push(Column::left(head("By"), starter::CELLS));
        }
        columns
    }
}

/// The progress's head names what it is measured against where the column has room for it.
fn running(cx: &Cx<'_>, names: &Names) -> Vec<Column> {
    let mut columns = running_in(cx, names);
    let widths = crate::shell::layout::widths(&columns, cx.wide);
    for (column, width) in columns.iter_mut().zip(widths) {
        if column.head == LONG_PROGRESS && fmt::cells(LONG_PROGRESS) > usize::from(width) {
            column.head = "Progress".into();
        }
    }
    columns
}

const LONG_PROGRESS: &str = "Progress of its usual time";

/// From so many cells on, the head over the cores says that they are of this moment. Under that,
/// its cells are the progress's.
const ROOMY: u16 = 140;

fn running_in(cx: &Cx<'_>, names: &Names) -> Vec<Column> {
    let mut columns = names.named(cx.page, true);
    let cores = match cx.wide >= ROOMY {
        true => Column::right("Cores now", 9),
        false => Column::right("Cores", 5),
    };
    columns.extend(match cx.page {
        // A small screen gives the progress what no time left needs.
        Width::Compact => vec![
            Column::rest("Progress"),
            Column::right("Left", names.left.clamp(4, 10)),
        ],
        Width::Full => vec![Column::rest(LONG_PROGRESS), Column::right("Left", 11)],
        Width::Wide => vec![
            Column::rest(LONG_PROGRESS),
            Column::right("Left", 11),
            cores,
            Column::right("Share", 5),
            Column::right("Memory", 18),
            Column::right("Started", 8),
        ],
    });
    columns
}

/// The names stand over the running rows already, so here their heads are left out.
fn waiting(width: Width, names: &Names) -> Vec<Column> {
    let mut columns = names.named(width, false);
    columns.extend([
        Column::rest("Why it waits"),
        Column::right("Earliest", if width == Width::Compact { 10 } else { 11 }),
    ]);
    columns.extend(match width {
        Width::Compact => vec![],
        Width::Full => vec![Column::right("Waited", 8)],
        Width::Wide => vec![
            Column::right("Waited", 10),
            Column::right("Threads, memory", 18),
            Column::right("Since", 8),
        ],
    });
    columns
}

/// Beside the detail: how it went, its names, its time and when. Wider: what broke too.
fn ended(cx: &Cx<'_>, names: &Names) -> Vec<Column> {
    let state = Column::left("Result", 9);
    let (took, when) = (Column::right("Took", 6), Column::right("When", 6));
    if narrow(cx) {
        // Beside the detail, which tells the result in words, what broke and where. The sign and
        // its colour say how it went.
        let mut columns = vec![
            Column::left("", 1),
            Column::left("Project", names.project),
            Column::rest("Target"),
        ];
        if roomy(cx) {
            // A short column has the short word, as the running rows do at that size.
            let head = if names.tree < 8 { "Where" } else { "Worktree" };
            columns.push(Column::left(head, names.tree));
        }
        columns.extend([Column::left("By", 8), took, when]);
        return columns;
    }
    let mut columns = vec![state];
    columns.extend(names.named(cx.width, true).into_iter().skip(1));
    columns.extend([Column::rest("What broke"), took, when]);
    if cx.width > Width::Compact {
        columns.push(Column::left("Ago", 14));
    }
    columns
}
