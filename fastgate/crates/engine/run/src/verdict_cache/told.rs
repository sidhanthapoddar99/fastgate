//! What a pass decision knows of a target that a later look at the runs asks for. It decides
//! nothing itself.

use fastgate_cache::ordinary::VerdictNote;

/// `None` is always "not known", as for a target that runs each time and so has no key.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Told {
    /// One number for its command, tools, settings, variables and input files, the same whatever is
    /// asked of it, however it is built and whatever became of earlier runs.
    pub work: Option<i64>,
    /// One number for the files that its result rests on and that the work does not hold: those its
    /// build read or made, and those its tests opened.
    pub evidence: Option<i64>,
    /// What became of the fresh pass.
    pub kept: Option<Result<(), String>>,
}

impl Told {
    /// What `note`, the decision about a target, tells. No decision says any of it yet.
    pub fn of(_note: &VerdictNote) -> Self {
        Self::default()
    }
}
