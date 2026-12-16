//! Which run a detail is about: the project by its whole name, its folder, when and by whom it
//! started, and the machine it ran on. Runs and Now open their details with it.

use crate::cx::Cx;
use crate::theme::Role;
use crate::widgets::{under, wrapped};
use crate::{fmt, say};
use fastgate_base::starter::Starter;
use ratatui::text::Line;

/// The facts of one run, a kept one or one in the queue.
pub(crate) struct Which<'a> {
    pub(crate) project: &'a str,
    pub(crate) worktree: &'a str,
    /// When it started; `None` when that is not known.
    pub(crate) started_ms: Option<i64>,
    pub(crate) by: &'a Starter,
}

/// The lines in `width` cells, each beside its name in the first `names` cells.
pub(crate) fn lines(
    cx: &Cx<'_>,
    which: &Which<'_>,
    (width, names): (u16, u16),
) -> Vec<Line<'static>> {
    let (t, words) = (cx.theme, &cx.facts.names);
    let cells = width.saturating_sub(names);
    let folder = path_lines(&words.path(which.worktree), usize::from(cells));
    let folder = folder
        .into_iter()
        .map(|l| Line::from(t.span(Role::Text, l)));
    let project = wrapped(t, Role::Text, &words.full(which.project), cells);
    let mut lines = under(t, ("Project", names), project);
    lines.extend(under(t, ("Folder", names), folder.collect()));
    for (name, text, role) in facts(cx, which) {
        lines.extend(under(t, (name, names), wrapped(t, role, &text, cells)));
    }
    lines
}

/// Which run it is, then what it does or did, where all of it fits in `rows`. Else what it does
/// or did comes first, because the list beside or above already says which run it is.
pub(crate) fn first(
    which: Vec<Line<'static>>,
    then: Vec<Line<'static>>,
    rows: u16,
) -> Vec<Line<'static>> {
    match which.len() + then.len() <= usize::from(rows) {
        true => which.into_iter().chain(then).collect(),
        false => then.into_iter().chain(which).collect(),
    }
}

/// When and by whom it started, and the machine with its system.
fn facts(cx: &Cx<'_>, which: &Which<'_>) -> [(&'static str, String, Role); 3] {
    let by = say::starter::by(which.by).map(|by| format!(", {by}"));
    let (started, when) = match which.started_ms {
        Some(ms) => (say::moment(&cx.facts.time, ms), Role::Text),
        None => ("unknown".to_owned(), Role::Dim),
    };
    let started = format!("{started}{}", by.unwrap_or_default());
    let host = cx.doc.host.as_deref().map(|h| format!(", {h}"));
    let machine = format!("this machine{}", host.unwrap_or_default());
    // Only this machine's runs are kept and queued, so its system is theirs.
    let (system, role) = match &cx.doc.system {
        Some(system) => (system.clone(), Role::Text),
        None => ("unknown".to_owned(), Role::Dim),
    };
    [
        ("Started", started, when),
        ("Ran on", machine, Role::Text),
        ("System", system, role),
    ]
}

/// A path in lines of `cells`, broken after a `/` where one fits, so no folder's name is split
/// where it need not be.
fn path_lines(path: &str, cells: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for part in path.split_inclusive(['/', '\\']) {
        let line = lines.last_mut().expect("one line at least");
        if line.is_empty() || fmt::cells(line) + fmt::cells(part) <= cells {
            line.push_str(part);
        } else {
            lines.push(part.to_owned());
        }
    }
    let width = u16::try_from(cells).unwrap_or(u16::MAX);
    lines
        .iter()
        .flat_map(|line| crate::widgets::broken(line, width))
        .collect()
}
