//! The settings pages' side of the program: reading every setting, opening one in its pop-up for
//! the page's layer, and saving it in that layer's file. The pop-up stays open until the program
//! answers, so a refusal shows beside the value that caused it.

use crate::app::mode::edit::{self, Editor};
use crate::app::mode::{Mode, SettingPage, Step};
use crate::app::{App, Effect, Need, Notice, Work};
use crate::catalogue::{Catalogue, Change, Entry, From, Kind, Layer, Saved};
use crate::cx::Catalogued;
use crate::pages::Page;

#[cfg(test)]
mod tests;

impl App {
    /// Asks the program for every setting each time a settings page opens, because a file may
    /// have changed outside. What was read stays shown until the new answer comes.
    pub(crate) fn ask_settings(&mut self, before: Page, effects: &mut Vec<Effect>) {
        if layer_of(self.page).is_none() && self.page != Page::InForce {
            return;
        }
        if before == self.page && self.catalogue != Catalogued::NotAsked {
            return;
        }
        if self.catalogue == Catalogued::NotAsked {
            self.catalogue = Catalogued::Reading;
        }
        effects.push(Effect::Work(Work::ReadSettings));
    }

    /// Takes the settings the program read.
    pub(crate) fn catalogue_read(&mut self, read: Result<Catalogue, String>) {
        self.catalogue = match read {
            Ok(catalogue) => Catalogued::Read(catalogue),
            Err(why) => Catalogued::Failed(why),
        };
        self.need = Need::Document;
    }

    /// The pop-up of the selected row's setting: setup's own choice on Global where setup offers
    /// it, else the editor for this page's layer. A row that is no setting shows its own words.
    pub(super) fn entry_page(&self) -> SettingPage {
        self.selected_entry()
            .map_or_else(SettingPage::default, |entry| self.page_for(entry))
    }

    /// The pop-up of one setting on the page that is open.
    pub(super) fn page_for(&self, entry: Entry) -> SettingPage {
        let setup = entry.setup.as_deref().and_then(|k| self.offered_choice(k));
        if let (Page::Global, Some(choice)) = (self.page, setup) {
            return SettingPage {
                choice: Some(choice),
                ..SettingPage::default()
            };
        }
        let (layer, why) = self.layer_for(&entry);
        SettingPage {
            editor: Some(Box::new(Editor::new(entry, layer, why))),
            ..SettingPage::default()
        }
    }

    pub(super) fn selected_entry(&self) -> Option<Entry> {
        let Catalogued::Read(catalogue) = &self.catalogue else {
            return None;
        };
        let item = self.shown.as_ref()?.item(self.position()?)?;
        let key = item.key.as_setting()?;
        catalogue.entries.iter().find(|e| e.key == key).cloned()
    }

    /// The layer and file this page writes the setting to, or why it writes nothing.
    fn layer_for(&self, entry: &Entry) -> (Option<(Layer, String)>, Option<String>) {
        let Catalogued::Read(catalogue) = &self.catalogue else {
            return (None, None);
        };
        let Some(layer) = layer_of(self.page) else {
            return (None, Some(change_where(entry)));
        };
        let file = catalogue.files.iter().find(|(l, _)| *l == layer);
        let file = file.map(|(_, f)| f.clone()).unwrap_or_default();
        let why = if layer != Layer::Global && catalogue.root.is_none() {
            "Open fastgate tui inside a project to change its settings.".to_owned()
        } else if !entry.layers.contains(&layer) {
            format!(
                "The {} file cannot hold it. {}",
                layer.name(),
                change_where(entry)
            )
        } else if entry.kind == Kind::Other {
            format!(
                "The view does not edit this. Edit {} instead.",
                self.short(&file)
            )
        } else {
            return (Some((layer, file)), None);
        };
        (None, Some(why))
    }

    /// A change to the open editor alone.
    pub(super) fn editor(&mut self, change: impl FnOnce(&mut Editor)) {
        if let Mode::Setting(page) = &mut self.mode
            && let Some(editor) = &mut page.editor
        {
            change(editor);
        }
    }

    /// `s`: saves what the pop-up shows, the open choice of setup included.
    pub(super) fn save_shown(&mut self) -> Vec<Effect> {
        let change = match &mut self.mode {
            Mode::Setting(page) if page.choice.is_some() => return self.save_pick(),
            Mode::Setting(page) => page.editor.as_mut().and_then(|e| e.save()),
            _ => None,
        };
        change.map_or_else(Vec::new, |c| self.send_setting(c))
    }

    /// Sends the editor's change to the program and keeps the pop-up open for its answer.
    pub(super) fn send_setting(&mut self, change: Change) -> Vec<Effect> {
        let Mode::Setting(page) = &mut self.mode else {
            return Vec::new();
        };
        let Some(editor) = page.editor.as_mut() else {
            return Vec::new();
        };
        let Some((layer, _)) = editor.layer.clone() else {
            return Vec::new();
        };
        editor.sent = Some(change.clone());
        editor.refused = None;
        editor.typing = false;
        let key = editor.entry.key.clone();
        self.say("Saving…");
        vec![Effect::Work(Work::SaveSetting { layer, key, change })]
    }

    /// Says what a save did and closes the pop-up; a refusal stays in the pop-up beside the value
    /// that caused it. The settings are read again either way.
    pub(crate) fn setting_saved(
        &mut self,
        layer: Layer,
        key: &str,
        saved: Result<Saved, String>,
    ) -> Vec<Effect> {
        let open = match &mut self.mode {
            Mode::Setting(page) => page
                .editor
                .as_deref_mut()
                .filter(|e| e.entry.key == key && e.layer.as_ref().map(|(l, _)| *l) == Some(layer)),
            _ => None,
        };
        let (open, sent) = match open {
            Some(editor) => (true, editor.sent.take()),
            None => (false, None),
        };
        match saved {
            Err(why) if open => {
                self.editor(|e| e.refused = Some(why));
                self.notice = None;
            }
            Err(why) => self.notice = Some(Notice::Failed(format!("{key} is not saved: {why}"))),
            Ok(saved) => {
                if open {
                    self.step(Step::Close);
                }
                self.notice = Some(Notice::Said(self.saved_words(layer, key, sent, &saved)));
            }
        }
        self.need = Need::Document;
        vec![Effect::Work(Work::ReadSettings)]
    }

    fn saved_words(&self, layer: Layer, key: &str, sent: Option<Change>, saved: &Saved) -> String {
        let file = self.short(&saved.file);
        let mut words = match (sent, saved.changed) {
            (Some(Change::Remove), true) => format!("{key} is taken out of {file}."),
            (Some(Change::Remove), false) => format!("{key} was not in {file}. Nothing changed."),
            (Some(Change::Set(v)), true) => format!("{key}: {} saved in {file}.", edit::said(&v)),
            (Some(Change::Set(v)), false) => format!(
                "{key}: {} was saved already. Nothing changed.",
                edit::said(&v)
            ),
            (None, _) => format!("{key} saved in {file}."),
        };
        if let Some(held) = &saved.in_force
            && held.from != From::Layer(layer)
        {
            let value = crate::catalogue::readable(key, &held.value);
            let from = edit::place(&held.from);
            words.push_str(&format!(" In force: {value} from {from}."));
        }
        words
    }

    /// A path with `~` for the home folder.
    pub(super) fn short(&self, path: &str) -> String {
        self.cx()
            .map_or_else(|| path.to_owned(), |cx| cx.facts.names.path(path))
    }
}

/// The layer whose file a settings page changes; `None` on a page that changes nothing.
pub(crate) fn layer_of(page: Page) -> Option<Layer> {
    match page {
        Page::Global => Some(Layer::Global),
        Page::Project => Some(Layer::Project),
        Page::Local => Some(Layer::Local),
        _ => None,
    }
}

/// The page whose list changes a layer's file.
fn page_of(layer: Layer) -> Page {
    match layer {
        Layer::Global => Page::Global,
        Layer::Project => Page::Project,
        Layer::Local => Page::Local,
    }
}

/// Where a setting can be changed, in words.
fn change_where(entry: &Entry) -> String {
    let pages: Vec<&str> = entry.layers.iter().map(|l| page_of(*l).title()).collect();
    match pages.as_slice() {
        [] => "No file a person edits can hold it.".to_owned(),
        [one] => format!("Change it on the {one} page."),
        [rest @ .., last] => format!("Change it on the {} or {last} page.", rest.join(", ")),
    }
}
