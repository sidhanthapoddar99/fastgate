//! A config file's box: opened on a row that is a config file, its text asked of the program and
//! taken when it comes, scrolled, and its path copied. Nothing here writes the file.

use super::By;
use crate::app::mode::{FileBox, Mode, SettingPage, Step};
use crate::app::{App, Effect, Work};
use crate::cx::Catalogued;

#[cfg(test)]
mod tests;

impl App {
    /// The selected row's config file, when it is one.
    pub(super) fn selected_file(&self) -> Option<String> {
        let item = self.shown.as_ref()?.item(self.position()?)?;
        item.key.as_file().map(str::to_owned)
    }

    /// Opens the box of config file `path` and asks the program for its text.
    pub(super) fn open_file(&mut self, path: String) -> Vec<Effect> {
        let file = FileBox {
            role: self.file_role(&path),
            path: path.clone(),
            read: None,
            top: 0,
        };
        let page = SettingPage {
            file: Some(file),
            ..SettingPage::default()
        };
        self.step(Step::Set(Box::new(page)));
        vec![Effect::Work(Work::ReadConfigFile(path))]
    }

    /// What a config file is, in a few words: as the catalogue lists it, else its layer's file.
    fn file_role(&self, path: &str) -> String {
        let Catalogued::Read(catalogue) = &self.catalogue else {
            return "config file".to_owned();
        };
        if let Some(source) = catalogue.sources.iter().find(|s| s.file == path) {
            return source.role.clone();
        }
        let layer = catalogue.files.iter().find(|(_, file)| file == path);
        layer.map_or("config file".to_owned(), |(l, _)| {
            format!("{} file", l.name())
        })
    }

    /// The text of `path`, while its box is open; an answer for a box since closed is dropped.
    pub(crate) fn config_file_read(&mut self, path: &str, read: Result<String, String>) {
        if let Some(file) = self.file_box()
            && file.path == path
        {
            file.read = Some(read);
            file.top = 0;
        }
    }

    /// The open file box, if one is open.
    pub(super) fn file_box(&mut self) -> Option<&mut FileBox> {
        match &mut self.mode {
            Mode::Setting(page) => page.file.as_mut(),
            _ => None,
        }
    }

    /// The open file's path, for `c`.
    pub(super) fn file_path(&self) -> Option<String> {
        match &self.mode {
            Mode::Setting(page) => page.file.as_ref().map(|f| f.path.clone()),
            _ => None,
        }
    }
}

/// The text moved as the keys ask: a line, a screen, or to its start or end.
pub(super) fn scroll_by(file: &mut FileBox, by: By, rows: usize) {
    let step = |n: i8| isize::from(n);
    match by {
        By::Rows(n) => file.scroll(step(n), rows),
        By::Screens(n) => {
            let screen = isize::try_from(rows.max(1)).unwrap_or(isize::MAX);
            file.scroll(step(n).saturating_mul(screen), rows);
        }
        By::First => file.top = 0,
        By::Last => file.scroll(isize::MAX, rows),
    }
}
