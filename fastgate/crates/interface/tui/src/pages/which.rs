//! Which run a detail is about: its ID, the project by its whole name, its folder, when and by whom
//! it started, its version of fastgate, and the machine it ran on. Runs and Now open their details
//! with it.

use crate::cx::Cx;
use crate::theme::Role;
use crate::widgets::{details, under, wrapped};
use crate::{fmt, say};
use fastgate_base::starter::Starter;
use ratatui::text::Line;

/// The facts of one run, a kept one or one in the queue.
pub(crate) struct Which<'a> {
    /// What names a kept run in every command. One in the queue has none yet.
    pub(crate) run_id: Option<&'a str>,
    pub(crate) project: &'a str,
    pub(crate) worktree: &'a str,
    /// When it started; `None` when that is not known.
    pub(crate) started_ms: Option<i64>,
    pub(crate) by: &'a Starter,
    /// The version of fastgate it runs or ran with; `None` when it did not say.
    pub(crate) fastgate: Option<&'a str>,
}

/// Which run it is: the project, the folder, when and where it started. The run's ID is apart,
/// because it comes before everything else, and the project's whole ID, because it comes after.
pub(crate) struct Facts {
    pub(crate) run_id: Option<Line<'static>>,
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) id: Vec<Line<'static>>,
}

impl Facts {
    /// The run's ID, the lines, then the project's ID.
    pub(crate) fn all(self) -> Vec<Line<'static>> {
        let lines = self.run_id.into_iter().chain(self.lines);
        lines.chain(self.id).collect()
    }
}

/// The lines in `width` cells, each beside its name in the first `names` cells.
pub(crate) fn lines(cx: &Cx<'_>, which: &Which<'_>, (width, names): (u16, u16)) -> Facts {
    let (t, words) = (cx.theme, &cx.facts.names);
    let cells = width.saturating_sub(names);
    let folder = path_lines(&words.path(which.worktree), usize::from(cells));
    let folder = folder
        .into_iter()
        .map(|l| Line::from(t.span(Role::Text, l)));
    let project = words.project(which.project);
    let run_id = which.run_id;
    let run_id = run_id.map(|id| details::run_id_line(t, id, (width, names)));
    let mut lines = under(
        t,
        ("Project", names),
        wrapped(t, Role::Text, &project, cells),
    );
    lines.extend(under(t, ("Folder", names), folder.collect()));
    for (name, text, role) in facts(cx, which) {
        lines.extend(under(t, (name, names), wrapped(t, role, &text, cells)));
    }
    // The whole ID, so the folder in fastgate's home can be found. A name a person chose is its
    // ID already.
    let id = match project != which.project {
        true => under(
            t,
            ("Project ID", names),
            wrapped(t, Role::Dim, which.project, cells),
        ),
        false => Vec::new(),
    };
    Facts { run_id, lines, id }
}

/// The run's ID, which run it is, then what it does or did, where all of it fits in `rows`. Else
/// what it does or did comes straight after the ID, because the list beside or above already says
/// which run it is. The project's ID comes last either way, so it never pushes what a person reads
/// out of view.
pub(crate) fn first(which: Facts, then: Vec<Line<'static>>, rows: u16) -> Vec<Line<'static>> {
    let Facts { run_id, lines, id } = which;
    let all = usize::from(run_id.is_some()) + lines.len() + then.len();
    let (first, second) = match all <= usize::from(rows) {
        true => (lines, then),
        false => (then, lines),
    };
    let lines = run_id.into_iter().chain(first).chain(second);
    lines.chain(id).collect()
}

/// When and by whom it started, with which version, and the machine with its system.
fn facts(cx: &Cx<'_>, which: &Which<'_>) -> [(&'static str, String, Role); 4] {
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
    let (version, known) = match which
        .fastgate
        .filter(|v| !v.is_empty() && *v != fmt::UNKNOWN)
    {
        Some(version) => (version, Role::Text),
        None => (fmt::UNKNOWN, Role::Dim),
    };
    [
        ("Started", started, when),
        ("Fastgate", version.to_owned(), known),
        ("Ran on", machine, Role::Text),
        ("System", system, role),
    ]
}

/// A path in lines of `cells`, broken after a `/` where one fits, so no folder's name is split
/// where it need not be.
pub(crate) fn path_lines(path: &str, cells: usize) -> Vec<String> {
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

#[cfg(test)]
mod tests;
