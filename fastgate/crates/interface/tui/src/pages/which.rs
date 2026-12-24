//! The facts of a run at the top of its details, in groups that are the same on every page: what
//! names it, where it ran, what only some runs have, and what it took. Runs and Now open their
//! details with it.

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

/// The groups of the facts, in the order in which they stand: what names the run, where it ran,
/// what only some runs have, and what it took.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Names,
    Place,
    Others,
    Took,
}

/// How long a fact stays in a box with few rows: the first ones go last. The list beside or above
/// already says which run it is, so what the run did stays before that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stays {
    RunId,
    Time,
    Others,
    Reused,
    Signs,
    Project,
    Folder,
    Started,
    Fastgate,
    RanOn,
    System,
    ProjectId,
}

/// The facts of a run in their groups. One that a run does not have has no line.
pub(crate) struct Facts(Vec<Fact>);

struct Fact {
    group: Group,
    stays: Stays,
    lines: Vec<Line<'static>>,
}

impl Facts {
    fn with(mut self, group: Group, stays: Stays, lines: Vec<Line<'static>>) -> Self {
        if !lines.is_empty() {
            self.0.push(Fact {
                group,
                stays,
                lines,
            });
        }
        self
    }

    /// What only some runs have.
    pub(crate) fn others(self, lines: Vec<Line<'static>>) -> Self {
        self.with(Group::Others, Stays::Others, lines)
    }

    /// The signs of a bar among those, which give way before the bar.
    pub(crate) fn signs(self, lines: Vec<Line<'static>>) -> Self {
        self.with(Group::Others, Stays::Signs, lines)
    }

    pub(crate) fn time(self, lines: Vec<Line<'static>>) -> Self {
        self.with(Group::Took, Stays::Time, lines)
    }

    pub(crate) fn reused(self, line: Option<Line<'static>>) -> Self {
        self.with(Group::Took, Stays::Reused, line.into_iter().collect())
    }

    /// The rows of the run's ID, which stay before all else.
    pub(crate) fn id_rows(&self) -> usize {
        let id = self.0.iter().filter(|f| f.stays == Stays::RunId);
        id.map(|f| f.lines.len()).sum()
    }

    /// The facts in at most `rows`, an empty line between two groups. Where not all of it fits,
    /// the empty lines go first, and then the facts that stay the shortest.
    pub(crate) fn rows(self, rows: usize) -> Vec<Line<'static>> {
        let mut facts = self.0;
        // Those of a group keep the order in which they came.
        facts.sort_by_key(|f| f.group);
        let all: usize = facts.iter().map(|f| f.lines.len()).sum();
        let gaps = facts.windows(2).filter(|two| two[0].group != two[1].group);
        let apart = all + gaps.count() <= rows;
        let mut order: Vec<usize> = (0..facts.len()).collect();
        order.sort_by_key(|at| facts[*at].stays);
        let mut left = rows;
        for at in order {
            facts[at].lines.truncate(left);
            left -= facts[at].lines.len();
        }
        let mut lines = Vec::new();
        let mut before = None;
        for fact in facts {
            if apart && before.is_some_and(|group| group != fact.group) {
                lines.push(Line::default());
            }
            before = Some(fact.group);
            lines.extend(fact.lines);
        }
        lines
    }
}

/// The facts in `width` cells, each beside its name in the first `names` cells.
pub(crate) fn lines(cx: &Cx<'_>, which: &Which<'_>, (width, names): (u16, u16)) -> Facts {
    let (t, words) = (cx.theme, &cx.facts.names);
    let cells = width.saturating_sub(names);
    let row = |name, (text, role): (String, Role)| {
        under(t, (name, names), wrapped(t, role, &text, cells))
    };
    let folder = path_lines(&words.path(which.worktree), usize::from(cells));
    let folder = folder.into_iter();
    let folder = folder.map(|l| Line::from(t.span(Role::Text, l))).collect();
    let project = words.project(which.project);
    // The whole ID, so the folder in fastgate's home can be found. A name a person chose is its
    // ID already.
    let id = (project != which.project).then(|| which.project.to_owned());
    let id = id.map(|id| row("Project ID", (id, Role::Text)));
    let run_id = which.run_id;
    let run_id = run_id.map(|id| details::run_id_line(t, id, (width, names)));
    let host = cx.doc.host.as_deref().map(|h| format!(", {h}"));
    let machine = format!("this machine{}", host.unwrap_or_default());
    // Only this machine's runs are kept and queued, so its system is theirs.
    let system = known(cx.doc.system.as_deref());
    Facts(Vec::new())
        .with(Group::Names, Stays::ProjectId, id.unwrap_or_default())
        .with(
            Group::Names,
            Stays::Fastgate,
            row("Fastgate", known(which.fastgate)),
        )
        .with(Group::Names, Stays::RunId, run_id.into_iter().collect())
        .with(
            Group::Names,
            Stays::Started,
            row("Started", started(cx, which)),
        )
        .with(
            Group::Place,
            Stays::Project,
            row("Project", (project, Role::Text)),
        )
        .with(
            Group::Place,
            Stays::Folder,
            under(t, ("Folder", names), folder),
        )
        .with(
            Group::Place,
            Stays::RanOn,
            row("Ran on", (machine, Role::Text)),
        )
        .with(Group::Place, Stays::System, row("System", system))
}

/// A fact that the document may not say.
fn known(said: Option<&str>) -> (String, Role) {
    match said.filter(|s| !s.is_empty() && *s != fmt::UNKNOWN) {
        Some(said) => (said.to_owned(), Role::Text),
        None => (fmt::UNKNOWN.to_owned(), Role::Dim),
    }
}

/// When and by whom it started.
fn started(cx: &Cx<'_>, which: &Which<'_>) -> (String, Role) {
    let by = say::starter::by(which.by).map(|by| format!(", {by}"));
    let (started, role) = match which.started_ms {
        Some(ms) => (say::moment(&cx.facts.time, ms), Role::Text),
        None => (fmt::UNKNOWN.to_owned(), Role::Dim),
    };
    (format!("{started}{}", by.unwrap_or_default()), role)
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
