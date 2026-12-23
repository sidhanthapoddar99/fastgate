//! A window of the list of runs, which a live view's Runs page asks for. It is the view's own
//! read, never written in a document.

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
