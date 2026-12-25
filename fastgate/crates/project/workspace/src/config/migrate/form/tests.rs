//! The new form of whole configs.

use super::{NewForm, NoteKind, new_form};
use std::path::Path;

/// Prints the new form of the config in `$FASTGATE_SHOW`, for a person who looks at it.
#[test]
#[ignore = "prints the config that FASTGATE_SHOW names"]
fn show() {
    let root = std::env::var("FASTGATE_SHOW").expect("FASTGATE_SHOW names a folder");
    let form = new_form(Path::new(&root), "0.9.0").unwrap_or_else(|faults| {
        panic!("{}", faults.iter().map(|f| format!("{f:?}\n")).collect::<String>())
    });
    print(&form);
}

fn print(form: &NewForm) {
    for (path, text) in &form.files {
        println!("=== {}\n{text}", path.display());
    }
    println!("=== NOTES");
    for note in &form.notes {
        let place = note.file.as_ref().map(|file| file.display().to_string());
        let line = note.line.unwrap_or_default();
        println!("{:?} {}:{line}: {}\n    {}", note.kind, place.unwrap_or_default(), note.old, note.text);
    }
    let _ = NoteKind::ByHand;
    println!("=== END");
}
