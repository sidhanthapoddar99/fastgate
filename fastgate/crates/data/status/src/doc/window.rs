//! The runs a live view asks for beside the newest of every project: a window of the list its Runs
//! page shows, the runs of the project it is in, and the last run of each checkout. They are the
//! view's own reads, never written in a document.

use super::CommandRun;

/// What the list asks of the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunsAsk {
    /// One project, or every one.
    pub project: Option<String>,
    /// When the range's first day starts: a run is in it when it ended then or later.
    pub since_ms: i64,
    pub by: RunsBy,
    pub largest_first: bool,
    /// Each word to find, in lower case, with the worktrees it names by a word the store does not
    /// keep, such as `main` or `here`.
    pub find: Vec<(String, Vec<String>)>,
    pub anchor: RunsAnchor,
    /// How many runs to read on each side of the anchor.
    pub around: usize,
    /// Whether runs given `--filter` or `--case` are in the list.
    pub narrowed: bool,
    /// Projects whose runs are not in the list, nor in its counts.
    pub without: Vec<String>,
}

/// What the runs are ordered by. Runs that tie stand newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunsBy {
    Started,
    Project,
    Whole,
    /// What a run's targets wrote; unknown stands last both ways.
    Wrote,
}

/// Where the window stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunsAnchor {
    Top,
    Bottom,
    /// About this run; at the top when it is not in the list.
    Run(String),
}

/// A part of the list, whole, and the ask it answers.
#[derive(Debug, Clone, PartialEq)]
pub struct RunWindow {
    pub asked: RunsAsk,
    /// How many runs the list holds.
    pub total: u64,
    /// How many it would hold without the words to find.
    pub all: u64,
    /// The place of the first of `runs` in the list.
    pub offset: u64,
    pub runs: Vec<CommandRun>,
}

/// What a live view asks for beside the document's own parts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunsWanted {
    /// Projects whose runs no list holds, so theirs never push out of a list what the view shows.
    pub without: Vec<String>,
    /// The project whose own newest runs are read, as many as the document lists of them all.
    pub project: Option<String>,
    /// Whether the last run of each checkout is read.
    pub checkouts: bool,
}

/// Whose runs a list holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunsFrom {
    /// The newest of one project, as many as this.
    Project { project: String, limit: u64 },
    /// The last one of each checkout, without those of these projects.
    Checkouts { without: Vec<String> },
}

/// Runs, newest first, and whose they are.
#[derive(Debug, Clone, PartialEq)]
pub struct RunList {
    pub from: RunsFrom,
    pub runs: Vec<CommandRun>,
}
