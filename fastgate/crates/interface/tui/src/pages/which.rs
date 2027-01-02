//! The facts of a run at the top of its details, in groups that are the same on every page: what
//! it took, what only some runs have, and what names it and where it ran. In a wide box two short
//! facts share a row. Every page that tells of a run opens its details with it.

use crate::cx::Cx;
use crate::theme::Role;
use crate::widgets::{details, under, wrapped};
use crate::{fmt, say};
use fastgate_base::starter::Starter;
use fastgate_base::version::newer;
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

/// The groups of the facts, in the order in which they stand: what the run took, what only some
/// runs have, and what names it and where it ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Group {
    Took,
    Others,
    Names,
}

/// From this width on, two short facts share a row.
const PAIRS: u16 = 80;
/// The cells between two facts of one row, at the least.
const APART: usize = 3;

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
pub(crate) struct Facts {
    facts: Vec<Fact>,
    width: u16,
}

/// One fact, or two that share a row.
struct Fact {
    group: Group,
    stays: Stays,
    lines: Vec<Line<'static>>,
}

impl Facts {
    fn with(mut self, group: Group, stays: Stays, lines: Vec<Line<'static>>) -> Self {
        if !lines.is_empty() {
            self.facts.push(Fact {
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
        let id = self.facts.iter().filter(|f| f.stays == Stays::RunId);
        id.map(|f| f.lines.len()).sum()
    }

    /// The facts in at most `rows`, an empty line between two groups. Where not all of it fits,
    /// the empty lines go first, and then the facts that stay the shortest.
    pub(crate) fn rows(self, rows: usize) -> Vec<Line<'static>> {
        let mut facts = self.facts;
        // Those of a group keep the order in which they came.
        facts.sort_by_key(|f| f.group);
        if self.width >= PAIRS {
            facts = paired(facts, usize::from(self.width));
        }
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

/// Two facts of a group that follow each other share a row where each has one line and both fit.
/// The second starts at the middle, or after the first where that one is longer. The row stays as
/// long as the fact of the two that stays longer.
fn paired(facts: Vec<Fact>, width: usize) -> Vec<Fact> {
    let mut rows: Vec<Fact> = Vec::new();
    let mut open = false;
    for fact in facts {
        let start = |first: &Fact| (width / 2).max(first.lines[0].width() + APART);
        let first = rows.last_mut().filter(|first| {
            let short = first.lines.len() == 1 && fact.lines.len() == 1;
            let alike = first.group == fact.group && fact.group != Group::Others;
            open && short && alike && start(first) + fact.lines[0].width() <= width
        });
        if let Some(first) = first {
            let pad = start(first) - first.lines[0].width();
            first.lines[0].push_span(" ".repeat(pad));
            first.lines[0].extend(fact.lines.into_iter().flatten());
            first.stays = first.stays.min(fact.stays);
            open = false;
        } else {
            rows.push(fact);
            open = true;
        }
    }
    rows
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
    // The page that is open in one project names it in its title.
    let titled = cx.scope.project() == Some(which.project);
    let project = match titled {
        true => Vec::new(),
        false => row("Project", (project, Role::Text)),
    };
    let named = |facts: Facts, (stays, lines)| facts.with(Group::Names, stays, lines);
    let facts = Facts {
        facts: Vec::new(),
        width,
    };
    let names = [
        (Stays::Started, row("Started", started(cx, which))),
        (Stays::RanOn, row("Ran on", (machine, Role::Text))),
        (Stays::RunId, run_id.into_iter().collect()),
        (Stays::Fastgate, row("Fastgate", version(cx, which))),
        (Stays::ProjectId, id.unwrap_or_default()),
        (Stays::System, row("System", system)),
        (Stays::Project, project),
        (Stays::Folder, under(t, ("Folder", names), folder)),
    ];
    names.into_iter().fold(facts, named)
}

/// A fact that the document may not say.
fn known(said: Option<&str>) -> (String, Role) {
    match said.filter(|s| !s.is_empty() && *s != fmt::UNKNOWN) {
        Some(said) => (said.to_owned(), Role::Text),
        None => (fmt::UNKNOWN.to_owned(), Role::Dim),
    }
}

/// The version it runs or ran with. In the queue, one that is older than this view is named as
/// such, because not every version can say so of itself.
fn version(cx: &Cx<'_>, which: &Which<'_>) -> (String, Role) {
    let own = &cx.doc.fastgate;
    let queued = which.fastgate.filter(|_| which.run_id.is_none());
    match queued.filter(|version| newer(own, version)) {
        Some(version) => (
            format!("{version}, older than this view's {own}"),
            Role::Warn,
        ),
        None => known(which.fastgate),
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
