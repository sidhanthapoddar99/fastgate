//! A look for a newer fastgate and its install, as the Updates rows of Global start them. The
//! program does each on a thread of its own, and its answer is said wherever the person is then.

use crate::app::mode::Mode;
use crate::app::{App, Effect, Need, Notice};
use crate::export::Export;
use crate::pages::Page;
use crate::updates::{Errand, Upgrade, UpgradeMove, found, not_while};

/// Without a key or the mouse for this long, a restart comes under nobody's hand.
const PAUSE_MS: u64 = 10_000;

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

    /// Hands the terminal to the other fastgate in this program's place, or says why not.
    pub(super) fn restart(&mut self) -> Vec<Effect> {
        let allowed = self.upgrade.restart();
        let allowed = allowed.and_then(|()| self.still_runs().map_or(Ok(()), Err));
        match allowed {
            Ok(()) => {
                let back = self.leave_word();
                self.upgrade.advance(UpgradeMove::Restart);
                vec![Effect::Restart(back)]
            }
            Err(why) => {
                self.say(&why);
                Vec::new()
            }
        }
    }

    /// The same by itself, once that takes nothing from the person: nothing is open that only this
    /// view knows, nothing it started still runs, and no key or mouse came for a while.
    pub(crate) fn restart_in_a_pause(&mut self) -> Vec<Effect> {
        match self.upgrade.restarts() && self.pauses() {
            true => self.restart(),
            false => Vec::new(),
        }
    }

    /// What this view started and a restart would cut off, as the reason not to restart now. The
    /// state of the upgrade itself holds a restart until an install ends.
    fn still_runs(&self) -> Option<String> {
        let what = match self.export {
            Export::Writing(_) => "an export is being written",
            _ if self.saving > 0 => "a change is being saved",
            _ if self.projects.removing.is_some() => "projects are being removed",
            _ => return None,
        };
        Some(not_while(what))
    }

    fn pauses(&self) -> bool {
        let still = self.clock.steady_ms.saturating_sub(self.touched_ms);
        let plain = matches!(self.mode, Mode::Menu | Mode::Page | Mode::Opened(_));
        // The page says where the zip is, and another view would not know.
        let exported = matches!(self.export, Export::Wrote(_) | Export::Failed(_));
        let reads = exported && self.page == Page::Export;
        // Another view would not know which projects were chosen.
        let chose = !self.projects.chosen.is_empty();
        still >= PAUSE_MS
            && !chose
            && plain
            && !reads
            && self.back.is_none()
            && self.still_runs().is_none()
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
            UpgradeMove::Installed(Err(why)) => Some(Notice::Failed(format!(
                "The update is not installed: {why}"
            ))),
            _ => None,
        };
        if self.upgrade.advance(step) {
            self.notice = notice.or(self.notice.take());
            self.need = Need::Document;
            self.dirty = true;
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
