//! A look for a newer fastgate and its install, as the Updates rows of Global start them. The
//! program does each on a thread of its own, and its answer is said wherever the person is then.

use crate::app::{App, Effect, Need, Notice};
use crate::updates::{Errand, Upgrade, UpgradeMove, found, in_place};

impl App {
    /// Asks the program once what it knows, when the first document has come.
    pub(crate) fn ask_updates(&mut self, effects: &mut Vec<Effect>) {
        if self.upgrade == Upgrade::NotAsked && self.held.is_some() {
            effects.extend(self.send_errand(UpgradeMove::Ask, Errand::Read));
        }
    }

    pub(super) fn check_updates(&mut self) -> Vec<Effect> {
        self.send_errand(UpgradeMove::Look, Errand::Look)
    }

    pub(super) fn install_update(&mut self) -> Vec<Effect> {
        self.send_errand(UpgradeMove::Install, Errand::Install)
    }

    /// Hands the terminal to the newer fastgate in this program's place, or says why not.
    pub(super) fn restart(&mut self) -> Vec<Effect> {
        match self.upgrade.restart() {
            Ok(()) => vec![Effect::Restart],
            Err(why) => {
                self.say(&why);
                Vec::new()
            }
        }
    }

    /// The view is back, because the fastgate in its place could not start in its stead.
    pub(crate) fn not_restarted(&mut self, why: &str) {
        self.notice = Some(Notice::Failed(format!("fastgate did not restart: {why}")));
        self.need = Need::Document;
    }

    /// Starts the errand, or says why nothing starts now.
    fn send_errand(&mut self, step: UpgradeMove, errand: Errand) -> Vec<Effect> {
        if !self.upgrade.advance(step) {
            self.say(&self.upgrade.refusal());
            return Vec::new();
        }
        self.need = Need::Document;
        vec![Effect::Updates(errand)]
    }

    /// Takes the program's answer. The one to the first question is only shown; the others are
    /// what the person waits for, so they are said too.
    pub(crate) fn updates_came(&mut self, step: UpgradeMove) {
        let notice = match &step {
            UpgradeMove::Looked(Ok(updates)) => Some(Notice::Said(found(updates))),
            UpgradeMove::Looked(Err(why)) => Some(Notice::Failed(format!(
                "The look for a newer fastgate failed: {why}"
            ))),
            UpgradeMove::Installed(Ok(version)) => Some(Notice::Said(in_place(version))),
            UpgradeMove::Installed(Err(why)) => Some(Notice::Failed(format!(
                "The update is not installed: {why}"
            ))),
            _ => None,
        };
        if self.upgrade.advance(step) {
            self.notice = notice.or(self.notice.take());
            self.need = Need::Document;
        }
    }

    /// Said when the person quits while a version is being put in place.
    pub(crate) fn say_install_first(&mut self) {
        let what = match &self.upgrade {
            Upgrade::Installing { version, .. } => version.as_str(),
            _ => "the update",
        };
        self.say(&format!(
            "Installing {what}. The view closes when it is done; Ctrl-C closes it now."
        ));
    }
}
