//! A setting's editor: a copy of the setting, the value being made for one layer's file, and the
//! row under the arrows. Nothing here writes: Enter or `s` hands back the change, and the program
//! checks and saves it.

use crate::app::act::Edit;
use crate::catalogue::{Change, Entry, From, Held, Kind, Layer, Value};

#[cfg(test)]
mod tests;
mod value;

use value::{checked, draft, edit_at, start};
pub(crate) use value::{place, plain, said};

/// One value a pick offers: what it saves, its label and what it means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Opt {
    pub(crate) value: Value,
    pub(crate) label: String,
    pub(crate) says: String,
}

/// What the editor makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Draft {
    /// One of these values; the picked one follows the arrows.
    Pick { options: Vec<Opt>, picked: usize },
    /// A text field, the cursor counted in characters.
    Text { text: String, cursor: usize },
    /// One line per item, the cursor in the item that has the keys.
    List { items: Vec<String>, cursor: usize },
    /// Nothing to make: the setting is shown only.
    Nothing,
}

/// What a row of the editor is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Row {
    Option(usize),
    Field,
    Item(usize),
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Editor {
    pub(crate) entry: Entry,
    /// The layer it writes, and that layer's file. `None`: it changes nothing, and `why` says why.
    pub(crate) layer: Option<(Layer, String)>,
    pub(crate) why: Option<String>,
    pub(crate) draft: Draft,
    /// The row under the arrows.
    pub(crate) at: usize,
    /// A text field or an item has the keys.
    pub(crate) typing: bool,
    /// The change sent, until the program answers.
    pub(crate) sent: Option<Change>,
    /// Why the program, or the editor itself, refused the last save.
    pub(crate) refused: Option<String>,
}

impl Editor {
    /// On a copy of `entry`, for `layer`'s file, or shown only with `why`.
    /// The file a save writes: the one this layer's value is in, such as a boundary's settings
    /// file that `fastgate.toml` points at, else the layer's own file.
    pub(crate) fn saves_in(&self) -> Option<String> {
        let (layer, own) = self.layer.as_ref()?;
        let held = self.entry.at(*layer).filter(|h| !h.file.is_empty());
        let file = held.map(|h| crate::catalogue::without_line(&h.file).to_owned());
        Some(file.unwrap_or_else(|| own.clone()))
    }

    pub(crate) fn new(entry: Entry, layer: Option<(Layer, String)>, why: Option<String>) -> Self {
        let draft = match (&layer, &entry.kind) {
            (None, _) | (_, Kind::Other) => Draft::Nothing,
            (Some((at, _)), kind) => draft(kind, start(&entry, *at)),
        };
        let typing = matches!(draft, Draft::Text { .. });
        let mut editor = Self {
            entry,
            layer,
            why,
            draft,
            at: 0,
            typing,
            sent: None,
            refused: None,
        };
        if let Draft::Pick { picked, .. } = editor.draft {
            editor.at = picked;
        }
        editor
    }

    /// Whether it can save at all.
    pub(crate) fn edits(&self) -> bool {
        self.layer.is_some() && self.draft != Draft::Nothing
    }

    /// The value this layer's file holds now.
    pub(crate) fn here(&self) -> Option<&Held> {
        self.layer.as_ref().and_then(|(l, _)| self.entry.at(*l))
    }

    /// Every row, in order.
    pub(crate) fn rows(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = match &self.draft {
            Draft::Pick { options, .. } => (0..options.len()).map(Row::Option).collect(),
            Draft::Text { .. } => vec![Row::Field],
            Draft::List { items, .. } => {
                let mut rows: Vec<Row> = (0..items.len()).map(Row::Item).collect();
                rows.push(Row::Add);
                rows
            }
            Draft::Nothing => Vec::new(),
        };
        if self.layer.is_some() && self.here().is_some() {
            rows.push(Row::Remove);
        }
        rows
    }

    pub(crate) fn row(&self) -> Option<Row> {
        self.rows().get(self.at).copied()
    }

    /// The arrows: a row at a time, kept inside the rows. A pick follows them, and a field or an
    /// item left behind lets the keys go.
    pub(crate) fn step(&mut self, by: isize) {
        let last = self.rows().len().saturating_sub(1);
        self.select(self.at.saturating_add_signed(by).min(last));
    }

    pub(crate) fn select(&mut self, at: usize) {
        if at >= self.rows().len() {
            return;
        }
        if at != self.at {
            self.leave_item();
        }
        self.at = at;
        self.refused = None;
        let row = self.rows()[at];
        match (&mut self.draft, row) {
            (Draft::Pick { picked, .. }, Row::Option(n)) => *picked = n,
            (_, Row::Field) => self.typing = true,
            _ => self.typing = false,
        }
    }

    /// A click: the row it lands on, and a field or an item takes the keys.
    pub(crate) fn click(&mut self, at: usize) {
        self.select(at);
        if let Some(Row::Item(_)) = self.row() {
            self.start_typing();
        }
    }

    /// Enter on the selected row: a change to save, or `None` when Enter only moved the keys.
    pub(crate) fn enter(&mut self) -> Option<Change> {
        match self.row()? {
            Row::Option(_) => self.save(),
            Row::Field if self.typing => self.save(),
            Row::Field => {
                self.start_typing();
                None
            }
            Row::Item(_) if self.typing => {
                self.leave_item();
                None
            }
            Row::Item(_) => {
                self.start_typing();
                None
            }
            Row::Add => {
                self.item(1);
                None
            }
            Row::Remove => Some(Change::Remove),
        }
    }

    /// What `s` saves: the value the editor shows. A value the editor can tell is wrong is kept
    /// back, with why.
    pub(crate) fn save(&mut self) -> Option<Change> {
        if !self.edits() {
            return None;
        }
        match self.value() {
            Ok(value) => Some(Change::Set(value)),
            Err(why) => {
                self.refused = Some(why);
                None
            }
        }
    }

    /// The value as the editor makes it, or why it cannot be saved.
    pub(crate) fn value(&self) -> Result<Value, String> {
        match &self.draft {
            Draft::Pick { options, picked } => options
                .get(*picked)
                .map(|o| o.value.clone())
                .ok_or_else(|| "Pick one of the options.".to_owned()),
            Draft::Text { text, .. } => checked(&self.entry.kind, text.trim()),
            Draft::List { items, .. } => Ok(Value::List(
                items
                    .iter()
                    .map(|i| i.trim().to_owned())
                    .filter(|i| !i.is_empty())
                    .collect(),
            )),
            Draft::Nothing => Err("Nothing here can be changed.".to_owned()),
        }
    }

    /// What is wrong with the text as typed so far, for the line under the field.
    pub(crate) fn problem(&self) -> Option<String> {
        match &self.draft {
            Draft::Text { text, .. } if !text.trim().is_empty() => {
                checked(&self.entry.kind, text.trim()).err()
            }
            _ => None,
        }
    }

    /// A key typed into the field or the item that has the keys.
    pub(crate) fn typed(&mut self, edit: Edit) {
        if !self.typing {
            return;
        }
        let at = self.row();
        let (text, cursor) = match (&mut self.draft, at) {
            (Draft::Text { text, cursor }, _) => (text, cursor),
            (Draft::List { items, cursor }, Some(Row::Item(n))) => match items.get_mut(n) {
                Some(item) => (item, cursor),
                None => return,
            },
            _ => return,
        };
        edit_at(text, cursor, edit);
        self.refused = None;
    }

    /// The cursor: a character either way, or to either end.
    pub(crate) fn cursor(&mut self, by: i8) {
        if !self.typing {
            return;
        }
        let at = self.row();
        let (length, cursor) = match (&mut self.draft, at) {
            (Draft::Text { text, cursor }, _) => (text.chars().count(), cursor),
            (Draft::List { items, cursor }, Some(Row::Item(n))) => {
                (items.get(n).map_or(0, |i| i.chars().count()), cursor)
            }
            _ => return,
        };
        *cursor = match by {
            i8::MIN => 0,
            i8::MAX => length,
            by => cursor.saturating_add_signed(isize::from(by)).min(length),
        };
    }

    /// Esc: a field or an item lets the keys go first. `false`: nothing had them, so it closes.
    pub(crate) fn back(&mut self) -> bool {
        if !self.typing {
            return false;
        }
        self.leave_item();
        self.typing = false;
        true
    }

    /// A list: `1` adds an item under the selected one and gives it the keys; `-1` deletes the
    /// selected item.
    pub(crate) fn item(&mut self, by: i8) {
        let at = self.row();
        let Draft::List { items, cursor } = &mut self.draft else {
            return;
        };
        match (by, at) {
            (1..=i8::MAX, Some(Row::Item(n))) => {
                items.insert(n + 1, String::new());
                self.at = n + 1;
            }
            (1..=i8::MAX, _) => {
                items.push(String::new());
                self.at = items.len() - 1;
            }
            (i8::MIN..=-1, Some(Row::Item(n))) => {
                items.remove(n);
                self.typing = false;
                return;
            }
            _ => return,
        }
        *cursor = 0;
        self.typing = true;
    }

    /// What is in force once this layer's value is taken out.
    pub(crate) fn after_remove(&self) -> Option<Held> {
        let (layer, _) = self.layer.as_ref()?;
        let mut rest = self.entry.clone();
        rest.set.retain(|h| h.from != From::Layer(*layer));
        rest.in_force()
    }

    /// The value that stands above this layer's file, which a change here does not move.
    pub(crate) fn above(&self) -> Option<Held> {
        let (layer, _) = self.layer.as_ref()?;
        let won = self.entry.set.first()?;
        let higher = match &won.from {
            From::Env(_) | From::Flag(_) => true,
            From::Layer(other) => other > layer,
            From::Other => *layer == Layer::Global,
            From::Default => false,
        };
        higher.then(|| won.clone())
    }

    fn start_typing(&mut self) {
        let length = match (&self.draft, self.row()) {
            (Draft::Text { text, .. }, _) => text.chars().count(),
            (Draft::List { items, .. }, Some(Row::Item(n))) => {
                items.get(n).map_or(0, |i| i.chars().count())
            }
            _ => return,
        };
        if let Draft::Text { cursor, .. } | Draft::List { cursor, .. } = &mut self.draft {
            *cursor = length;
        }
        self.typing = true;
    }

    /// An item left empty goes when it lets the keys go.
    fn leave_item(&mut self) {
        let at = self.row();
        if let (Draft::List { items, .. }, Some(Row::Item(n)), true) =
            (&mut self.draft, at, self.typing)
            && items.get(n).is_some_and(|i| i.trim().is_empty())
        {
            items.remove(n);
            self.at = self.at.min(self.rows().len().saturating_sub(1));
        }
        if matches!(self.row(), Some(Row::Item(_))) {
            self.typing = false;
        }
    }
}
