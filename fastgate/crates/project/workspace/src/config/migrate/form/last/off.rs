//! The checks that the new files switch off, because the old config had none there. Without a word
//! about them nobody would know that one line turns them on.

use crate::config::form::yaml::Yaml;
use crate::config::migrate::form::draft::Draft;
use crate::config::migrate::form::note::{Note, NoteKind};
use crate::config::migrate::form::plan::role::CheckKind;

pub(super) fn write(draft: &mut Draft<'_>) {
    let off = draft.pages.iter().filter_map(|(path, page)| {
        let Yaml::Map(body) = &page.body else {
            return None;
        };
        let is_off = |kind: &CheckKind| matches!(body.get(kind.key()), Some(Yaml::Bool(false)));
        let lines = CheckKind::ALL.iter().filter(|kind| is_off(kind));
        let lines: Vec<String> = lines
            .map(|kind| format!("`{}: false`", kind.key()))
            .collect();
        let text = match &lines[..] {
            [] => return None,
            [line] => format!("{line}. Take the line out, and this check runs"),
            lines => format!("{}. Take a line out, and that check runs", lines.join(", ")),
        };
        Some(Note {
            kind: NoteKind::SwitchedOff,
            file: Some(path.into()),
            line: None,
            old: String::new(),
            text,
        })
    });
    let off: Vec<Note> = off.collect();
    draft.notes.extend(off);
}
