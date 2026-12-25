//! `d` and `D` on Global: the recommended option of the selected row, or of every row after a
//! list of what would change. Both take the settings out of the home's files, so fastgate's
//! defaults hold, and a better default of a later version arrives by itself.

use crate::app::mode::{SettingPage, Step};
use crate::app::{App, Effect, Need, Notice, Work};
use crate::cx::{Catalogued, Offered};
use crate::pages::setup::advice::{self, Advice};
use crate::pages::{Enter, Page};

impl App {
    pub(super) fn take_advice(&mut self) -> Vec<Effect> {
        if !self.gives_advice() {
            return Vec::new();
        }
        if let Enter::Choose(key) = self.enter() {
            let Some(choice) = self.offered_choice(&key) else {
                return Vec::new();
            };
            if advice::of_choice(&choice) == Advice::Taken {
                self.say("It is on the recommended option already.");
                return Vec::new();
            }
            self.say("Saving…");
            // The theme is kept in the view's own file.
            return match choice.theme {
                true => vec![Effect::Work(Work::SaveSetup {
                    picked: choice.recommended,
                    key,
                })],
                false => vec![Effect::Work(Work::TakeAdvice(vec![key]))],
            };
        }
        let Some(entry) = self.selected_entry() else {
            self.say("This row has no recommended option.");
            return Vec::new();
        };
        match advice::of(&entry) {
            Advice::Taken => self.say("It is on the recommended value already."),
            Advice::Decides(who) => self.say(&format!("Nothing is recommended here ({who}).")),
            Advice::Take(_) => {
                self.say("Saving…");
                return vec![Effect::Work(Work::TakeAdvice(vec![entry.key]))];
            }
        }
        Vec::new()
    }

    /// Opens the list of what taking every recommended option would change.
    pub(super) fn preview_advice(&mut self) {
        if !self.gives_advice() {
            return;
        }
        let (Catalogued::Read(catalogue), Offered::Read(choices)) =
            (&self.catalogue, &self.offered)
        else {
            self.say("The settings are not read yet.");
            return;
        };
        let offers = advice::all(catalogue, choices);
        if offers.is_empty() {
            self.say("Every setting is on its recommended option already.");
            return;
        }
        let preview = advice::Preview { offers, top: 0 };
        self.step(Step::Set(SettingPage::Advice(preview)));
    }

    fn gives_advice(&mut self) -> bool {
        if self.page != Page::Global {
            self.say("Only the Global page has recommended options to take.");
        }
        self.page == Page::Global
    }

    /// Says what was saved, or why not, and reads the page's settings again.
    pub(crate) fn advice_taken(
        &mut self,
        keys: &[String],
        saved: Result<Vec<String>, String>,
    ) -> Vec<Effect> {
        let what = match keys {
            [one] => one.clone(),
            many => format!("{} settings", many.len()),
        };
        self.notice = Some(match saved {
            Err(why) => Notice::Failed(format!("{what}: nothing was saved: {why}")),
            Ok(files) if files.is_empty() => {
                Notice::Said(format!("{what}: recommended already. Nothing changed."))
            }
            Ok(files) => {
                let files: Vec<_> = files.iter().map(|file| self.short(file)).collect();
                let files = files.join(" and ");
                Notice::Said(format!("{what}: the recommended value, saved in {files}."))
            }
        });
        self.need = Need::Document;
        vec![
            Effect::Work(Work::ReadSetup),
            Effect::Work(Work::ReadSettings),
        ]
    }
}
