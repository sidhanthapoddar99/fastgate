//! What a person chose on each page, where they came from, so Esc can put it back, and the list
//! that `p` opens.

use crate::cx::Cx;
use crate::model::totals::{Scope, outcomes};
use crate::pages::{Page, RowKey};
use fastgate_status::Commands;

/// Which row is selected. A row is known by what it is, so a document never moves the mark to
/// another row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Choice {
    /// The page's own first row, whichever that is by now.
    #[default]
    Lead,
    /// `at`: where it stood last, for when it is gone.
    Row { key: RowKey, at: usize },
}

impl Choice {
    /// Finds the row again among the new ones. When it is gone, `in_place` chooses the one that
    /// stands there now, else the choice is [`Choice::Lead`]. `true`: another row took its place.
    pub(crate) fn settle(&mut self, rows: &[&RowKey], in_place: bool) -> bool {
        let Self::Row { key, at } = self else {
            return false;
        };
        if let Some(now) = rows.iter().position(|r| *r == key) {
            *at = now;
            return false;
        }
        let at = (*at).min(rows.len().saturating_sub(1));
        let next = rows.get(at).filter(|_| in_place);
        *self = next.map_or(Self::Lead, |key| Self::Row {
            key: (*key).clone(),
            at,
        });
        next.is_some()
    }
}

/// What a page keeps while another one is open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PageState {
    pub(crate) choice: Choice,
    /// The first visible row of the table.
    pub(crate) top: usize,
    /// The first visible row of a box that shows only some of its rows, on a page that scrolls as a
    /// whole.
    pub(crate) rows: usize,
    /// The row whose detail was scrolled, and by how many lines. Another row starts at its top.
    pub(crate) read: Option<(RowKey, usize)>,
    /// 0: the page's own order. Else one more than the place in its sorts.
    pub(crate) sort: usize,
    pub(crate) find: String,
}

/// One jump: the place that was left, and what the page it went to held before.
#[derive(Debug)]
pub(crate) struct Place {
    pub(crate) page: Page,
    pub(crate) scope: Scope,
    pub(crate) onto: PageState,
    /// The find text that the jump brought.
    pub(crate) brought: String,
}

/// What Enter does on a row of the list of projects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pick {
    All,
    One(String),
    /// Shows the projects in temporary folders, or hides them again.
    Temporary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectRow {
    pub(crate) pick: Pick,
    pub(crate) name: String,
    /// The folder in view belongs to it.
    pub(crate) here: bool,
    /// `None`: the row counts none.
    pub(crate) runs: Option<u64>,
    pub(crate) last: String,
}

/// The list of projects. Its rows are fixed while it is open, so a new run cannot shift them
/// under a finger.
#[derive(Debug, Default)]
pub(crate) struct Picker {
    rows: Vec<ProjectRow>,
    pub(crate) typed: String,
    /// A place in `shown()`.
    pub(crate) at: usize,
}

impl Picker {
    /// This folder's project stands first, so `p` and Enter give "only mine". While a project is
    /// on, all of them do, so the same two keys give "everything again".
    pub(crate) fn new(cx: &Cx<'_>) -> Self {
        let (names, range) = (&cx.facts.names, cx.scope.range.window());
        let commands = cx.commands().ok();
        let hidden: Vec<&String> = cx.facts.aside.hidden().collect();
        let listed = names.projects().iter().filter(|id| !hidden.contains(id));
        let mut rows: Vec<(Option<i64>, ProjectRow)> = listed
            .map(|id| {
                let newest = commands.and_then(|c| newest(c, id));
                let row = ProjectRow {
                    name: names.project(id),
                    here: cx.facts.here.as_ref() == Some(id),
                    runs: Some(commands.map_or(0, |c| outcomes(c, Some(id), range).runs())),
                    last: newest.map_or_else(String::new, |ms| cx.facts.time.ago(ms)),
                    pick: Pick::One(id.clone()),
                };
                (newest, row)
            })
            .collect();
        rows.sort_by(|(a, x), (b, y)| {
            let mine = y.here.cmp(&x.here);
            mine.then(b.cmp(a)).then_with(|| x.name.cmp(&y.name))
        });
        let mut rows: Vec<ProjectRow> = rows.into_iter().map(|(_, row)| row).collect();
        let all = ProjectRow {
            pick: Pick::All,
            name: "all projects".into(),
            here: false,
            runs: Some(rows.iter().filter_map(|r| r.runs).sum()),
            last: String::new(),
        };
        let mine_first = cx.scope.project.is_none() && rows.first().is_some_and(|r| r.here);
        rows.insert(usize::from(mine_first), all);
        rows.extend(Self::temporary(cx));
        Self {
            rows,
            ..Self::default()
        }
    }

    /// The one line for the projects in temporary folders, however many there are.
    fn temporary(cx: &Cx<'_>) -> Option<ProjectRow> {
        let known = Some(cx.temporary()).filter(|n| *n > 0)?;
        let (state, does) = match cx.scope.temporary {
            true => ("shown", "Enter hides them"),
            false => ("hidden", "Enter shows them"),
        };
        Some(ProjectRow {
            pick: Pick::Temporary,
            name: format!("{} temporary {state}", crate::fmt::number(known as u64)),
            here: false,
            runs: None,
            last: does.into(),
        })
    }

    /// The rows whose name or whole ID holds every typed word, because the name shows no ID.
    pub(crate) fn shown(&self) -> Vec<&ProjectRow> {
        let typed = self.typed.to_lowercase();
        let words: Vec<&str> = typed.split_whitespace().collect();
        self.rows
            .iter()
            .filter(|r| {
                let id = match &r.pick {
                    Pick::One(id) => id.as_str(),
                    Pick::All | Pick::Temporary => "",
                };
                let name = format!("{} {id}", r.name).to_lowercase();
                words.iter().all(|w| name.contains(w))
            })
            .collect()
    }

    pub(crate) fn marked(&self) -> Option<&ProjectRow> {
        self.shown().get(self.at).copied()
    }
}

/// When the project's newest listed command started.
fn newest(c: &Commands, project: &str) -> Option<i64> {
    let of = c.runs.iter().filter(|r| r.project == project);
    of.map(|r| r.started_ms).max()
}
