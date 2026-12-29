//! What a person chose on each page, where they came from, so Esc can put it back, and the lists
//! that `e`, `w` and, with an export, `p` open.

use crate::model::look::Days;
use crate::model::scope::{Depth, Scope};
use crate::model::study::Versions;
use crate::pages::{Page, RowKey};
use std::path::{Path, PathBuf};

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

/// What a page keeps of its list of projects and of the project opened from it, apart from each
/// other, so a way in and back out finds both as they were left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Levels {
    projects: PageState,
    inside: PageState,
    /// What `inside` is of.
    of: Depth,
}

impl Levels {
    pub(crate) fn at(&self, depth: &Depth) -> &PageState {
        match depth {
            Depth::Projects => &self.projects,
            _ => &self.inside,
        }
    }

    pub(crate) fn at_mut(&mut self, depth: &Depth) -> &mut PageState {
        match depth {
            Depth::Projects => &mut self.projects,
            _ => &mut self.inside,
        }
    }

    /// The page opens at `depth`. The rows of another project than the one before start anew.
    pub(crate) fn open(&mut self, depth: &Depth) {
        if *depth != Depth::Projects && self.of != *depth {
            (self.inside, self.of) = (PageState::default(), depth.clone());
        }
    }

    /// The page opens anew: both lists start at the row each leads with, or the projects at `row`.
    pub(crate) fn lead(&mut self, row: Option<RowKey>) {
        self.projects.lead(row);
        self.inside.lead(None);
    }
}

impl PageState {
    /// Whether nobody moved in it yet.
    pub(crate) fn is_new(&self) -> bool {
        self.choice == Choice::Lead && self.find.is_empty()
    }

    /// To the top, with `row` selected, or the page's own first row.
    pub(crate) fn lead(&mut self, row: Option<RowKey>) {
        self.choice = row.map_or(Choice::Lead, |key| Choice::Row { key, at: 0 });
        self.top = 0;
    }
}

/// One jump: the place that was left, and what the page it went to held before.
#[derive(Debug)]
pub(crate) struct Place {
    pub(crate) page: Page,
    pub(crate) scope: Scope,
    pub(crate) onto: Levels,
    /// The find text that the jump brought.
    pub(crate) brought: String,
}

/// What Enter does on a row of an open list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pick {
    All,
    One(String),
    /// Reads this export. `None`: the runs of this machine.
    Source(Option<PathBuf>),
    /// Compares two versions of fastgate. `None`: the days in view with those before them.
    Versions(Option<Versions>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) pick: Pick,
    pub(crate) name: String,
    /// What the name alone does not say.
    pub(crate) says: String,
}

impl Row {
    fn plain(pick: Pick, name: impl Into<String>, says: impl Into<String>) -> Self {
        Self {
            pick,
            name: name.into(),
            says: says.into(),
        }
    }
}

/// What a list offers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum List {
    /// The projects of an export.
    #[default]
    Projects,
    /// Whose runs Analytics reads.
    Sources,
    /// What Compare holds the runs against.
    Versions,
}

impl List {
    /// What stands on the box around it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Projects => "Projects",
            Self::Sources => "Exports",
            Self::Versions => "Versions",
        }
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Projects => "Which project?",
            Self::Sources => "Whose runs? A path to a zip works too",
            Self::Versions => "Compare what?",
        }
    }

    /// What a text that no row holds gives.
    pub(crate) fn none(self) -> &'static str {
        match self {
            Self::Projects => "No project has this name.",
            Self::Sources => "No export in Downloads has this name, and it is no path to a zip.",
            Self::Versions => "No two kept versions have this in their names.",
        }
    }
}

/// An open list, such as that of the exports. Its rows are fixed while it is open, so a new run
/// cannot shift them under a finger.
#[derive(Debug, Default)]
pub(crate) struct Picker {
    pub(crate) of: List,
    rows: Vec<Row>,
    pub(crate) typed: String,
    /// A place in `shown()`.
    pub(crate) at: usize,
}

impl Picker {
    fn new(of: List, rows: Vec<Row>) -> Self {
        Self {
            of,
            rows,
            ..Self::default()
        }
    }

    /// The projects of an export, which are not those of this machine.
    pub(crate) fn exported(projects: &[String]) -> Self {
        let one = |id: &String| Row::plain(Pick::One(id.clone()), id, "");
        let all = Row::plain(Pick::All, ALL, "");
        let rows = std::iter::once(all).chain(projects.iter().map(one));
        Self::new(List::Projects, rows.collect())
    }

    /// Whose runs there are to read: those of this machine, `kept` of them, and the exports that
    /// were found, the newest first.
    pub(crate) fn sources(kept: Option<u64>, exports: &[PathBuf]) -> Self {
        let kept = kept.map_or_else(String::new, |n| {
            format!("{} kept", crate::fmt::count(n, "run", "runs"))
        });
        let here = Row::plain(Pick::Source(None), HERE, kept);
        let one = |path: &PathBuf| {
            let pick = Pick::Source(Some(path.clone()));
            Row::plain(pick, export_name(path), "an export in Downloads")
        };
        let rows = std::iter::once(here).chain(exports.iter().map(one));
        Self::new(List::Sources, rows.collect())
    }

    /// The days before those in view, then each version against the one before it, the newest
    /// first, then every other two. `versions`: the newest first.
    pub(crate) fn versions(versions: &[String], days: Days) -> Self {
        let before = format!("{} against {}", days.name(), days.before_name());
        let days = Row::plain(Pick::Versions(None), before, "");
        let pair = |apart: usize| {
            let pairs = versions.iter().zip(versions.iter().skip(apart));
            pairs.map(|(after, before)| {
                let pick = Pick::Versions(Some((before.clone(), after.clone())));
                Row::plain(pick, against(before, after), "every kept run of both")
            })
        };
        let rows = std::iter::once(days).chain((1..versions.len()).flat_map(pair));
        Self::new(List::Versions, rows.collect())
    }

    /// The rows whose name or whole ID holds every typed word, because the name shows no ID.
    pub(crate) fn shown(&self) -> Vec<&Row> {
        let typed = self.typed.to_lowercase();
        let words: Vec<&str> = typed.split_whitespace().collect();
        self.rows
            .iter()
            .filter(|r| {
                let id = match &r.pick {
                    Pick::One(id) => id.as_str(),
                    _ => "",
                };
                let name = format!("{} {id}", r.name).to_lowercase();
                words.iter().all(|w| name.contains(w))
            })
            .collect()
    }

    /// What Enter picks: the marked row, or the zip whose path was typed.
    pub(crate) fn picked(&self) -> Option<Pick> {
        let marked = self.shown().get(self.at).map(|row| row.pick.clone());
        marked.or_else(|| Some(Pick::Source(Some(self.typed_zip()?))))
    }

    /// The path of a zip that was typed. Whether it is there, the read says.
    pub(crate) fn typed_zip(&self) -> Option<PathBuf> {
        let typed = self.typed.trim();
        let is_zip = self.of == List::Sources && typed.to_lowercase().ends_with(".zip");
        is_zip.then(|| PathBuf::from(typed))
    }
}

const ALL: &str = "all projects";
/// The runs of this machine, as the filter line and the list call them.
pub(crate) const HERE: &str = "this machine";

/// The file's name alone, because the exports lie in one folder.
pub(crate) fn export_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// `0.7.0 against 0.7.1`, the earlier one first, as `--fastgate` takes them.
pub(crate) fn against(before: &str, after: &str) -> String {
    format!("{before} against {after}")
}
