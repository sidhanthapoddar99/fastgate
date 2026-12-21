//! What the project's packages add to a gate: one line, and an exit that is worse than the
//! ladder's own when a finding is red or, for a project with a rule, when nobody knows.

use super::Report;

impl Report {
    /// Checks the project's packages after the rungs of a gate that ran: a stored pass says nothing
    /// about a list that changed since. An interrupted gate has its answer already.
    pub(in crate::commands::gate) fn judge_packages(&mut self) {
        if !self.was_interrupted() {
            self.judged = (self.packages.take()).map(|packages| packages.judge(None));
        }
    }

    /// Tests alone answer for the tests alone.
    pub(super) fn with_packages(&self, ladder: u8) -> u8 {
        match &self.judged {
            Some(judged) if self.mode != "test" => judged.exit(ladder),
            _ => ladder,
        }
    }

    pub(super) fn packages_line(&self) -> Option<&str> {
        self.judged.as_ref()?.line.as_deref()
    }

    pub(super) fn packages_document(&self) -> Option<&serde_json::Value> {
        self.judged.as_ref().map(|judged| &judged.document)
    }
}
