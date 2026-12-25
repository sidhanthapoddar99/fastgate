//! What `fastgate config migrate` prints: the new files, how the checks compare, and last what
//! could not be carried over, because that is the reader's work.

use fastgate_workspace::config::migrate::form::NoteKind;
use fastgate_workspace::config::migrate::form::steps::{Compared, Moved, Outcome, State, Step};
use std::fmt::Write;
use std::path::PathBuf;

/// How many characters of a value a line of the comparison holds.
const VALUE: usize = 60;

pub(super) fn of(moved: &Moved, step: Step, global: bool) -> String {
    let mut text = String::new();
    if step == Step::RemoveOld {
        text.push_str(&list("deleted:", &moved.removed));
        text.push_str("Commit this together with the new files.\n");
        return text;
    }
    for file in &moved.files {
        let state = match file.state {
            State::New => "",
            State::There => ", is there already",
            State::Replaces => ", in place of the old one",
        };
        let path = file.path.display();
        match step {
            Step::Show => {
                let _ = writeln!(text, "==> {path}{state}\n{}", file.shown().trim_end());
                text.push('\n');
            }
            _ => {
                let _ = writeln!(text, "wrote {path}{state}");
            }
        }
    }
    compared(&moved.checks, &mut text);
    notes(moved, &mut text);
    text.push('\n');
    text.push_str(&last(moved, step, global));
    text
}

/// The last line says where the project stands now.
fn last(moved: &Moved, step: Step, global: bool) -> String {
    let count = moved.files.len();
    let flags = if global { " --global" } else { "" };
    let loads = moved.faults.is_empty();
    match (step, loads) {
        (Step::Show, true) => format!(
            "Nothing is written. `fastgate config migrate{flags} --write` writes these {count} \
             file(s).\n"
        ),
        (Step::Show, false) => format!(
            "Nothing is written. The new files do not load yet, for the reasons named here. After \
             `fastgate config migrate{flags} --write` you can correct them.\n"
        ),
        (_, false) => "The new files are written and do not load yet, for the reasons named here. \
                       Correct them, and run `fastgate check`.\n"
            .to_owned(),
        (_, true) if global => {
            "The new files are written and load. The old one is called fastgate.toml.old now.\n"
                .to_owned()
        }
        (_, true) => "The new files are written and load, and the old ones are not read any more. \
                      Go on with `fastgate check`, then `fastgate gate --all`, then `fastgate \
                      config migrate --remove-old`.\n"
            .to_owned(),
    }
}

/// The text for a place that has no old config.
pub(super) fn nothing(moved: &Moved, global: bool) -> String {
    let mut text = match global {
        true => format!("{} has no old settings; there is nothing to do\n", moved.root.display()),
        false => "the config has today's form; there is nothing to do\n".to_owned(),
    };
    if !moved.old.is_empty() {
        text.push_str(&list("Nothing reads these old files, so delete them:", &moved.old));
    }
    text
}

pub(super) fn list(title: &str, files: &[PathBuf]) -> String {
    let lines = files.iter().map(|file| format!("  {}\n", file.display()));
    format!("{title}\n{}", lines.collect::<String>())
}

/// How the checks of both sides compare. The ones that are the same are only counted.
fn compared(checks: &[Compared], text: &mut String) {
    if checks.is_empty() {
        return;
    }
    let count = |outcome| checks.iter().filter(|check| check.outcome == outcome).count();
    let _ = writeln!(
        text,
        "\nChecks: {} same, {} changed, {} only in the old config, {} only in the new one",
        count(Outcome::Same),
        count(Outcome::Changed),
        count(Outcome::OnlyOld),
        count(Outcome::OnlyNew)
    );
    for check in checks {
        let old = check.old.as_deref().unwrap_or_default();
        let new = check.new.join(", ");
        let _ = match check.outcome {
            Outcome::Same => continue,
            Outcome::Changed => writeln!(text, "  {old} -> {new}"),
            Outcome::OnlyOld => writeln!(text, "  {old}: only in the old config"),
            Outcome::OnlyNew => writeln!(text, "  {new}: new"),
        };
        for change in &check.changes {
            let (old, new) = (short(&change.old), short(&change.new));
            let _ = writeln!(text, "      {}: {old} -> {new}", change.what);
        }
    }
}

/// One line of a value.
fn short(value: &str) -> String {
    let line = value.replace('\n', " ");
    match line.char_indices().nth(VALUE) {
        _ if line.is_empty() => "none".to_owned(),
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line,
    }
}

fn notes(moved: &Moved, text: &mut String) {
    let titles = [
        (NoteKind::ByHand, "Not carried over, and yours to do"),
        (NoteKind::Changed, "Carried over, and a little different now"),
        (NoteKind::Dropped, "Gone, and nothing needs it"),
        (NoteKind::Comment, "Comments that found no place"),
    ];
    for (kind, title) in titles {
        let of_kind: Vec<_> = moved.notes.iter().filter(|note| note.kind == kind).collect();
        if of_kind.is_empty() {
            continue;
        }
        let _ = writeln!(text, "\n{title}:");
        for note in of_kind {
            let place = match (&note.file, note.line) {
                (Some(file), Some(line)) => format!("{}:{line}: ", file.display()),
                (Some(file), None) => format!("{}: ", file.display()),
                _ => String::new(),
            };
            let old = if note.old.is_empty() { String::new() } else { format!("{}\n    ", note.old) };
            let _ = writeln!(text, "  {place}{old}{}", note.text);
        }
    }
}
