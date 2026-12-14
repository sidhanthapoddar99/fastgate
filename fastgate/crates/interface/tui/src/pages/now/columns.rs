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
    let compact = cx.width == Width::Compact;
    let names = Names::of(now, cx);
    let alone = !now.has(RUNNING);
    let idle = alone && !now.has(WAITING);
    // Under rows that go on, a small screen has no row to spare for a title: the words of these
    // rows say that they ended.
    let title = (idle || !compact).then(|| title(now, cx, idle));
    vec![
        Section::new(None, true, running(cx.width, &names)),
        Section::new(
            None,
            alone || !compact,
            waiting(cx.width, &names, alone || compact),
        ),
        Section::new(
            Some("What runs now is unknown".into()),
            false,
            vec![Column::rest("")],
        ),
        Section::new(title, false, ended(cx.width, &names)),
    ]
}

/// What stands over the runs that ended. Without a row above, it is the answer of the page.
fn title(now: &Now, cx: &Cx<'_>, idle: bool) -> String {
    let nothing = match &now.gap {
        _ if !idle => return "Last finished, Enter opens one".into(),
        Some(Gap::Reading) => "Reading the queue…".into(),
        Some(_) => return "Last finished, Enter opens one".into(),
        None => nothing(cx),
    };
    format!("{nothing} These finished last, Enter opens one:")
}

/// `Nothing is running.`
pub(super) fn nothing(cx: &Cx<'_>) -> String {
    match &cx.scope.project {
        Some(id) => format!("Nothing of {} is running.", cx.facts.names.project(id)),
        None => "Nothing is running.".into(),
    }
}

/// The cells of the state, of the three names and of who started it, which a small screen leaves to
/// the detail. A longer name takes more room, up to a limit, and all sections have the same, so
/// their columns stand under each other.
struct Names(Vec<u16>);

impl Names {
    fn of(now: &Now, cx: &Cx<'_>) -> Self {
        let mut longest = [0; 3];
        let names = &cx.facts.names;
        for row in (0..now.places.len()).filter_map(|at| now.at(cx, at)) {
            let (project, target, tree) = match row {
                Row::Run(r) => (&r.project, r.target.clone(), r.worktree.to_string_lossy()),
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
        // `slot-12` cut to six cells would name another slot.
        Self(match cx.width {
            Width::Compact => vec![
                9,
                project.clamp(7, 9),
                target.clamp(8, 10),
                tree.clamp(6, 8),
            ],
            Width::Full => vec![
                9,
                project.clamp(9, 12),
                target.clamp(10, 15),
                tree.clamp(8, 12),
                starter::CELLS,
            ],
            Width::Wide => vec![
                9,
                project.clamp(14, 18),
                target.clamp(16, 22),
                tree.clamp(12, 16),
                starter::CELLS,
            ],
        })
    }

    fn columns(&self, heads: [&'static str; 5]) -> Vec<Column> {
        let columns = heads.iter().zip(&self.0);
        columns.map(|(head, n)| Column::left(head, *n)).collect()
    }

    fn named(&self, width: Width) -> Vec<Column> {
        let tree = if width == Width::Compact {
            "Where"
        } else {
            "Worktree"
        };
        self.columns(["State", "Project", "Target", tree, "By"])
    }
}

fn running(width: Width, names: &Names) -> Vec<Column> {
    let mut columns = names.named(width);
    columns.extend(match width {
        Width::Compact => vec![Column::rest("Progress"), Column::right("Left", 10)],
        Width::Full => vec![
            Column::rest("Progress of its usual time"),
            Column::right("Left", 13),
            Column::right("Threads", 7),
            Column::right("Memory", 9),
        ],
        Width::Wide => vec![
            Column::rest("Progress of its usual time"),
            Column::right("Left", 13),
            Column::right("Threads", 10),
            Column::right("Memory", 18),
            Column::right("Started", 8),
        ],
    });
    columns
}

/// The names stand over the running rows already, so here they are left out, unless nothing runs.
fn waiting(width: Width, names: &Names, named: bool) -> Vec<Column> {
    let mut columns = if named {
        names.named(width)
    } else {
        names.columns([""; 5])
    };
    columns.extend([
        Column::rest("Why it waits"),
        Column::right("Earliest", if width == Width::Compact { 10 } else { 13 }),
    ]);
    columns.extend(match width {
        Width::Compact => vec![],
        Width::Full => vec![Column::right("Waited", 18)],
        Width::Wide => vec![
            Column::right("Waited", 10),
            Column::right("Threads, memory", 18),
            Column::right("Since", 8),
        ],
    });
    columns
}

fn ended(width: Width, names: &Names) -> Vec<Column> {
    let mut columns = names.columns([""; 5]);
    columns.extend([Column::rest(""), Column::right("", 7), Column::right("", 6)]);
    if width > Width::Compact {
        columns.push(Column::left("", 14));
    }
    columns
}
