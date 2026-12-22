//! `x` on Improve: a stored suggestion's status moves on, and the program saves it in the store,
//! where `fastgate improve` and every later view read it.

use crate::app::{App, Need};
use crate::app::{Ask, Effect, Notice, Work};

impl App {
    pub(super) fn mark(&mut self) -> Vec<Effect> {
        let (Some(cx), Some(at), Some(shown)) = (self.cx(), self.selected(), &self.shown) else {
            self.say("Select a suggestion first.");
            return Vec::new();
        };
        match shown.model.mark(&cx, at) {
            Err(why) => {
                self.say(&why);
                Vec::new()
            }
            Ok(mark) => {
                self.say(&format!("Setting it {}…", words(mark.status)));
                vec![Effect::Work(Work::Mark {
                    project: mark.project,
                    key: mark.key,
                    status: mark.status.to_owned(),
                })]
            }
        }
    }

    /// The status was saved, or why not. Once saved, the document is read again so the row shows it.
    pub(crate) fn marked(&mut self, status: &str, saved: Result<String, String>) -> Vec<Effect> {
        match saved {
            Err(why) => {
                self.notice = Some(Notice::Failed(format!("The status is not saved: {why}")));
                Vec::new()
            }
            Ok(id) => {
                let said = format!(
                    "{} is {}. fastgate improve shows it too.",
                    id,
                    words(status)
                );
                self.notice = Some(Notice::Said(said));
                self.need = Need::Document;
                vec![Effect::Ask(Ask::Refresh)]
            }
        }
    }
}

/// `in-progress` as a person reads it.
fn words(status: &str) -> String {
    status.replace('-', " ")
}
