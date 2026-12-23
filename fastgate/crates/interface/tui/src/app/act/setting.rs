//! A setting's pop-up: opened on the selected row, its pick moved and saved, and what the program
//! answers. A choice of setup is edited on a copy, so closing without Enter changes nothing.

use super::{Act, By};
use crate::app::mode::edit::Editor;
use crate::app::mode::{Mode, SettingPage, Step};
use crate::app::{App, Effect, Need, Notice, Work};
use crate::cx::Offered;
use crate::pages::Page;
use crate::setup::Choice;
use crate::theme::Scheme;
use crate::widgets::details::Button;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;

impl App {
    /// Asks the program what setup offers, the first time Setup shows.
    pub(crate) fn ask_setup(&mut self, effects: &mut Vec<Effect>) {
        if self.page == Page::Global && self.offered == Offered::NotAsked {
            self.offered = Offered::Reading;
            effects.push(Effect::Work(Work::ReadSetup));
            if self.need == Need::Nothing {
                self.need = Need::Document;
            }
        }
    }

    /// Opens the selected row's box: the choice of setup named `key` with its options, else the
    /// row's config file with its text, else the row's setting in its editor, else the row's own
    /// words.
    pub(super) fn open_setting(&mut self, key: Option<&str>) -> Vec<Effect> {
        if key.is_none()
            && let Some(path) = self.selected_file()
        {
            return self.open_file(path);
        }
        let page = match key.and_then(|key| self.offered_choice(key)) {
            Some(choice) => SettingPage::Choice(Box::new(choice)),
            None => self.entry_page(),
        };
        self.step(Step::Set(page));
        Vec::new()
    }

    /// A copy of the choice of setup named `key`, once setup's choices are read.
    pub(super) fn offered_choice(&self, key: &str) -> Option<Choice> {
        match &self.offered {
            Offered::Read(choices) => choices.iter().find(|c| c.key == key).cloned(),
            _ => None,
        }
    }

    /// Within a row that options share, else `←` closes, as Esc does.
    pub(super) fn side(&mut self, by: i8) {
        let moved = match &mut self.mode {
            Mode::Setting(SettingPage::Choice(choice)) => choice.step_within(by > 0),
            _ => false,
        };
        if !moved && by < 0 {
            self.step(Step::Close);
        }
    }

    /// Saves the open choice at its pick and closes. A pop-up without options only closes. In a
    /// setting's editor, Enter does what the selected row offers, and in the words of a row whose
    /// command turns something on, it runs that.
    pub(super) fn save_pick(&mut self) -> Vec<Effect> {
        let Mode::Setting(page) = &self.mode else {
            return Vec::new();
        };
        if matches!(page, SettingPage::Removal(_)) {
            return self.answer_removal();
        }
        if matches!(page, SettingPage::Words) && self.repair().is_some() {
            return self.turn_on();
        }
        let Mode::Setting(page) = &mut self.mode else {
            return Vec::new();
        };
        let save = match page {
            SettingPage::Editor(editor) => {
                let change = editor.enter();
                return change.map_or_else(Vec::new, |c| self.send_setting(c));
            }
            SettingPage::Choice(choice) => Some(Work::SaveSetup {
                key: choice.key.clone(),
                picked: choice.picked,
            }),
            SettingPage::Advice(preview) => {
                let keys = preview.offers.iter().map(|offer| offer.key.clone());
                Some(Work::TakeAdvice(keys.collect()))
            }
            SettingPage::Words | SettingPage::File(_) | SettingPage::Removal(_) => None,
        };
        self.step(Step::Close);
        if save.is_some() {
            self.say("Saving…");
        }
        save.map(Effect::Work).into_iter().collect()
    }

    /// Over the pop-up: a click on an option picks it, one on a command copies it, one outside
    /// closes, and the wheel moves.
    pub(super) fn popup_mouse(&mut self, event: MouseEvent) -> Vec<Effect> {
        let by = match event.kind {
            MouseEventKind::ScrollDown => 1,
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::Down(MouseButton::Left) => 0,
            _ => return Vec::new(),
        };
        if by != 0 {
            // The wheel turns the list of projects, and never what is picked under it.
            let list = matches!(self.mode, Mode::Setting(SettingPage::Removal(_)));
            let by = if list { By::Screens(by) } else { By::Rows(by) };
            return self.act(Act::Move(by));
        }
        let at = Position::new(event.column, event.row);
        match self.button_at(at) {
            Some(Button::Copy) => return self.act(Act::Copy),
            Some(Button::TurnOn) => return self.act(Act::TurnOn),
            _ => {}
        }
        let hit = self.cx().and_then(|cx| {
            let (over, popup, _) = crate::shell::over::setting::popup(self, &cx)?;
            Some(crate::widgets::popup::at(over, &popup, at))
        });
        match (hit.flatten(), &mut self.mode) {
            (None, _) => self.step(Step::Close),
            (Some(Some(option)), Mode::Setting(SettingPage::Choice(choice))) => choice.pick(option),
            (Some(Some(option)), Mode::Setting(SettingPage::Editor(editor))) => {
                editor.click(option);
            }
            // The first click picks, and one on what is picked does it.
            (Some(Some(option)), Mode::Setting(SettingPage::Removal(asks))) => {
                let remove = option == crate::shell::over::removal::REMOVE;
                if asks.remove == remove {
                    return self.answer_removal();
                }
                asks.pick(remove);
            }
            _ => {}
        }
        Vec::new()
    }

    pub(crate) fn offered_read(&mut self, read: Result<Vec<Choice>, String>) {
        self.offered = match read {
            Ok(choices) => Offered::Read(choices),
            Err(why) => Offered::Failed(why),
        };
        self.need = Need::Document;
    }

    /// Says what was saved, takes a saved theme at once, and reads the choices again.
    pub(crate) fn setup_saved(
        &mut self,
        key: &str,
        picked: usize,
        saved: Result<Vec<String>, String>,
    ) -> Vec<Effect> {
        let named = self.chosen(key, picked);
        let files = match saved {
            Ok(files) => files,
            Err(why) => {
                self.notice = Some(Notice::Failed(format!("{} is not saved: {why}", named.0)));
                return Vec::new();
            }
        };
        self.notice = Some(Notice::Said(self.saved_in(&named, &files)));
        // A theme says what it always said, also that it does not show without colour.
        if let (Some(scheme), Some(file)) = (named.2, files.first()) {
            self.theme = self.theme.with(scheme);
            self.notice = Some(self.saved(Ok(file.clone())));
        }
        // The rows keep the choices they have until the new ones come, so the selected row stays.
        vec![Effect::Work(Work::ReadSetup)]
    }

    /// The choice's title, the label of option `picked`, and the theme it names.
    fn chosen(&self, key: &str, picked: usize) -> (String, String, Option<Scheme>) {
        let Offered::Read(choices) = &self.offered else {
            return (key.to_owned(), String::new(), None);
        };
        let Some(choice) = choices.iter().find(|c| c.key == key) else {
            return (key.to_owned(), String::new(), None);
        };
        let label = choice.options.get(picked).map(|o| o.label.clone());
        let label = label.unwrap_or_default();
        let scheme = choice.theme.then(|| Scheme::named(&label)).flatten();
        (choice.title.clone(), label, scheme)
    }

    fn saved_in(
        &self,
        (title, label, _): &(String, String, Option<Scheme>),
        files: &[String],
    ) -> String {
        if files.is_empty() {
            return format!("{title}: {label} was saved already. Nothing changed.");
        }
        let short = |file: &String| {
            self.cx()
                .map_or(file.clone(), |cx| cx.facts.names.path(file))
        };
        let files: Vec<String> = files.iter().map(short).collect();
        format!("{title}: {label}, saved in {}.", files.join(" and "))
    }
}

/// The editor's row moved as the arrows ask.
pub(super) fn edit_by(editor: &mut Editor, by: By) {
    match by {
        By::Rows(n) | By::Screens(n) => editor.step(isize::from(n)),
        By::First => editor.select(0),
        By::Last => editor.select(editor.rows().len().saturating_sub(1)),
    }
}

/// The pick moved as the arrows ask: a row at a time, or to the first or the last option. In a
/// row that options share, a screen up or down is several options more or less.
pub(super) fn pick_by(choice: &mut Choice, by: By) {
    match by {
        By::Screens(n) if choice.in_row() => {
            choice.leap_within(n < 0);
        }
        By::Rows(n) | By::Screens(n) => {
            for _ in 0..n.unsigned_abs() {
                choice.step_row(n > 0);
            }
        }
        By::First => choice.pick(0),
        By::Last => choice.pick(choice.options.len().saturating_sub(1)),
    }
}
