//! `x` on Improve: the status of an entry moves on, and the program saves it where
//! `fastgate improve` and every later view read it. Before one is ignored, a line asks why.

use crate::app::mode::{Mode, Reason, Step};
use crate::app::{App, Need};
use crate::app::{Ask, Effect, Notice, Work};
use crate::model::worth::Way;
use crate::pages::improve::shows_words;
use crate::pages::{IGNORED, Page};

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
                // The next `x` moves the same one, wherever its new status puts it.
                self.scope.worth.way = Some(Way {
                    project: mark.project.clone(),
                    key: mark.key.clone(),
                });
                if let Some(row) = self.position() {
                    self.select(row);
                }
                if mark.status == IGNORED {
                    self.step(Step::Reason(Reason {
                        project: mark.project,
                        key: mark.key,
                        text: String::new(),
                    }));
                    return Vec::new();
                }
                self.say(&format!("Setting it {}…", words(mark.status)));
                vec![Effect::Work(Work::Mark {
                    project: mark.project,
                    key: mark.key,
                    status: mark.status.to_owned(),
                    reason: None,
                })]
            }
        }
    }

    /// Ignores the entry for the typed reason. Without one the line stays.
    pub(super) fn ignore(&mut self) -> Vec<Effect> {
        let Mode::Reasoning(reason) = &self.mode else {
            return Vec::new();
        };
        let text = reason.text.trim();
        if text.is_empty() {
            self.say("Type a reason first. Esc leaves the entry as it is.");
            return Vec::new();
        }
        let work = Work::Mark {
            project: reason.project.clone(),
            key: reason.key.clone(),
            status: IGNORED.to_owned(),
            reason: Some(text.to_owned()),
        };
        self.step(Step::Close);
        self.say("Setting it ignored…");
        vec![Effect::Work(work)]
    }

    /// All of Improve's list, the warnings alone, or what is ignored.
    pub(super) fn turn_shows(&mut self) {
        if self.page != Page::Improve || !self.scope.opened() {
            self.say("Only the list of a project on Improve has warnings to show alone.");
            return;
        }
        self.scope.worth.shows = self.scope.worth.shows.next();
        self.say(shows_words(self.scope.worth.shows));
        self.lead();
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
                // Nobody worked out what a closed one wins, and it can be open now.
                self.analyses.refresh();
                vec![Effect::Ask(Ask::Refresh)]
            }
        }
    }
}

/// `in-progress` as a person reads it.
fn words(status: &str) -> String {
    status.replace('-', " ")
}
