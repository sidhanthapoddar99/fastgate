//! What a setting's box says under its options: the selected option, what the setting does, its
//! default, every place that sets it with the one in force first, the note, the file a save
//! writes, and what the last save met.

use super::edit::Lines;
use crate::app::mode::edit::{self, Draft, Editor, Row};
use crate::catalogue::{Held, readable};
use crate::theme::{Role, Theme};
use ratatui::text::{Line, Span};

/// The cells a value takes in the list of places before its source.
const VALUE: usize = 24;

pub(super) fn explain(
    t: &Theme,
    editor: &Editor,
    short: &dyn Fn(&str) -> String,
    width: u16,
    out: &mut Lines,
) {
    picked(t, editor, width, out);
    out.words(t, Role::Text, &editor.entry.about, width);
    out.blank();
    places(t, editor, short, out);
    if let Some(note) = &editor.entry.note {
        out.blank();
        out.words(t, Role::Warn, note, width);
    }
    if let Some(why) = &editor.why {
        out.blank();
        out.words(t, Role::Dim, why, width);
    }
    if editor.edits() {
        out.blank();
        after(t, editor, short, width, out);
    }
}

/// The option under the arrows, by its label and what it means.
fn picked(t: &Theme, editor: &Editor, width: u16, out: &mut Lines) {
    let (Some(Row::Option(n)), Draft::Pick { options, .. }) = (editor.row(), &editor.draft) else {
        return;
    };
    let Some(option) = options.get(n) else {
        return;
    };
    out.put(
        Line::from(Span::styled(option.label.clone(), t.bold())),
        None,
    );
    out.words(t, Role::Text, &option.says, width);
    out.blank();
}

/// Each place that sets it, the one in force marked, then the default.
fn places(t: &Theme, editor: &Editor, short: &dyn Fn(&str) -> String, out: &mut Lines) {
    out.put(Line::from(Span::styled("Where it is set", t.bold())), None);
    let entry = &editor.entry;
    for (at, held) in entry.set.iter().enumerate() {
        out.put(place(t, &entry.key, held, at == 0, short), None);
    }
    let default = entry
        .default
        .as_deref()
        .map_or("unset".to_owned(), |d| readable(&entry.key, d));
    let line = Line::from(vec![
        mark(t, entry.set.is_empty()),
        t.span(
            Role::Dim,
            format!("{:VALUE$}  ", crate::fmt::fit(&default, VALUE)),
        ),
        t.span(Role::Dim, "the default"),
    ]);
    out.put(line, None);
}

fn place(
    t: &Theme,
    key: &str,
    held: &Held,
    wins: bool,
    short: &dyn Fn(&str) -> String,
) -> Line<'static> {
    let value = crate::fmt::fit(&readable(key, &held.value), VALUE);
    let role = if wins { Role::Text } else { Role::Dim };
    // A file's name says which place it is, so it stands alone; a default, a variable or a
    // flag has no file and is said in words.
    let place = match held.file.is_empty() {
        true => edit::place(&held.from),
        false => short(&held.file),
    };
    Line::from(vec![
        mark(t, wins),
        t.span(role, format!("{value:VALUE$}  ")),
        t.span(role, place),
    ])
}

/// `●` beside the value in force.
fn mark(t: &Theme, wins: bool) -> Span<'static> {
    match wins {
        true => t.span(Role::Accent, "  ● "),
        false => Span::raw("    "),
    }
}

/// The file saving writes, what stands above it, and why the last save was refused.
fn after(t: &Theme, editor: &Editor, short: &dyn Fn(&str) -> String, width: u16, out: &mut Lines) {
    if let Some(file) = editor.saves_in() {
        out.words(t, Role::Dim, &format!("Saves in {}", short(&file)), width);
    }
    if let Some(above) = editor.above() {
        let words = format!(
            "{} from {} stands above this file, so a change here does not show until that is \
             unset.",
            readable(&editor.entry.key, &above.value),
            edit::place(&above.from)
        );
        out.words(t, Role::Warn, &words, width);
    }
    if editor.sent.is_some() {
        out.words(t, Role::Dim, "Saving…", width);
    }
    if let Some(refused) = &editor.refused {
        out.words(t, Role::Bad, &format!("Not saved: {refused}"), width);
    }
}
