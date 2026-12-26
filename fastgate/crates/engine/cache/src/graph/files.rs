//! The files a candidate result must prove before it can answer a run.

use super::numbers::Role;
use super::question::Proved;
use super::row::Verdict;
use fastgate_graph::Chosen;
use std::path::PathBuf;

/// A file that a result rests on, as the result saw it.
pub(super) struct Seen {
    /// `None` when its name is no text, or when another version wrote it.
    pub(super) place: Option<(Role, PathBuf)>,
    pub(super) digest: [u8; 32],
}

/// A result that answers if its files are as they were.
pub(super) struct Candidate {
    pub(super) proved: Proved,
    pub(super) rests: Vec<Seen>,
    /// Asked for only when the answer decides. `None` too in a row of an older version.
    pub(super) verdict: Option<Verdict>,
    /// Stands for all that the result says.
    pub(super) chosen: Chosen,
}
