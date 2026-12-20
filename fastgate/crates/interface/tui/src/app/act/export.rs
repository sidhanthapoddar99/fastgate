//! The export, as the Export page starts it. The program writes the zip on a thread of its own,
//! and says where it is wherever the person is then.

use crate::app::{App, Effect, Need, Notice};
use crate::export::ExportMove;

impl App {
    pub(super) fn start_export(&mut self) -> Vec<Effect> {
        if !self.export.advance(ExportMove::Start) {
            self.say("The zip is being written; it is said here when it is done.");
            return Vec::new();
        }
        self.need = Need::Document;
        vec![Effect::Export]
    }

    /// Takes a step or the answer. The answer is said, because the person waits for it.
    pub(crate) fn export_came(&mut self, step: ExportMove) {
        let notice = match &step {
            ExportMove::Done(Ok(written)) => Some(Notice::Said(written.said())),
            ExportMove::Done(Err(why)) => {
                Some(Notice::Failed(format!("No zip was written: {why}")))
            }
            ExportMove::Start | ExportMove::Step(_) => None,
        };
        if self.export.advance(step) {
            self.need = Need::Document;
            if notice.is_some() {
                self.notice = notice;
            }
        }
    }
}
