//! What one look at the passes knows, for a later one of the same process. A run that looked no
//! pass up opens the store at a target's first red case and once more at its end, and the target
//! may have changed a file in between. So the end looks again, and asks only what the first look
//! does not answer any more.

use super::{Run, tools::Answers};
use fastgate_cache::files::Files;
use std::sync::Arc;

/// The look at the checkout, and what the project's tools answered under it.
pub struct Known {
    answers: Answers,
    files: Option<Arc<Files>>,
}

impl<'a> Run<'a> {
    pub fn known(self) -> Known {
        Known {
            answers: self.answers,
            files: self.files,
        }
    }

    /// This run with what an earlier one over the same checkout and config knew. An answer that
    /// needs a tool's release or a file is kept only while that is the same, as between the look
    /// before a run's commands and the one after them.
    pub fn knowing(self, known: Known) -> Self {
        let Known { mut answers, files } = known;
        answers.next_phase();
        Self {
            answers,
            files,
            ..self
        }
    }
}
