//! What every page is narrowed to: how deep the pages are open, the days, and what is left out.

use crate::model::totals::Range;

/// How deep the pages are open. The pages about projects list them first, and show the rows of
/// one once a person opens it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Depth {
    /// The list of projects.
    #[default]
    Projects,
    /// One project, by its ID.
    One(String),
    /// Every project as one, on the pages that add them up.
    All,
}

/// What every page is narrowed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) depth: Depth,
    /// The days a page counts inside a project. The lists of projects always count 7.
    pub(crate) range: Range,
    /// How Activity is looked at.
    pub(crate) look: super::look::Look,
    /// How Analytics is.
    pub(crate) study: super::study::Study,
    /// A month of Git history is useful even where the run pages count just a week.
    pub(crate) code_days: super::look::Days,
    pub(crate) code_tab: crate::pages::quality::Tab,
    /// What Improve shows beside its list.
    pub(crate) worth: super::worth::Worth,
    /// Which picture of a run is drawn, and which of its folds are open.
    pub(crate) shape: super::shape::Shape,
    /// Runs given `--filter` or `--case` are shown. They are hidden at first, because an agent
    /// makes many and each tells little of how the project goes.
    pub(crate) narrowed: bool,
    /// Projects in temporary folders are shown. They are hidden at first, because trials and tests
    /// make many of them and nobody works in one.
    pub(crate) temporary: bool,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            depth: Depth::Projects,
            range: Range::Week,
            look: Default::default(),
            study: Default::default(),
            code_days: super::look::Days::Month,
            code_tab: Default::default(),
            worth: Default::default(),
            shape: Default::default(),
            narrowed: false,
            temporary: false,
        }
    }
}

impl Scope {
    /// The project that is open. `None` for every project.
    pub(crate) fn project(&self) -> Option<&str> {
        match &self.depth {
            Depth::One(id) => Some(id),
            Depth::Projects | Depth::All => None,
        }
    }

    /// Whether the pages are open past their lists of projects.
    pub(crate) fn opened(&self) -> bool {
        self.depth != Depth::Projects
    }
}
