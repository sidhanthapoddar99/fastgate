//! What `fastgate config migrate` prints: the new files, how the checks compare, and last what
//! could not be carried over, because that is the reader's work.

use fastgate_base::config_files::MAIN;
use fastgate_workspace::config::migrate::form::steps::{Compared, Moved, Outcome, State, Step};
use fastgate_workspace::config::migrate::form::{Note, NoteKind};
use std::fmt::Write;
use std::path::PathBuf;

/// What becomes of the old settings of the computer.
const OLD_STAYS: &str = "fastgate 0.8 still reads the old fastgate.toml \
     beside it, so keep that one until no project of this computer needs 0.8 any more.";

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
            "Nothing is written. The reasons named here stand against the new files. While it is only \
             that they do not load, `fastgate config migrate{flags} --write` still writes them, and \
             you can correct them.\n"
        ),
        (_, false) => "The new files are written and do not load yet, for the reasons named here. \
                       Correct them, and run `fastgate check`.\n"
            .to_owned(),
        (_, true) if global => format!("The new files are written and load. {OLD_STAYS}\n"),
        (_, true) => "The new files are written and load, and the old ones are not read any more. \
                      Go on with `fastgate check`, then `fastgate gate --all`, then `fastgate \
                      config migrate --remove-old`.\n"
            .to_owned(),
    }
}

/// The text for a place that has no old config.
pub(super) fn nothing(moved: &Moved, global: bool) -> String {
    let mut text = match global {
        true if !moved.old.is_empty() => {
            return format!(
                "{} is there, so there is nothing to do. {OLD_STAYS}\n",
                moved.root.join(MAIN).display()
            );
        }
        true => format!(
            "{} has no old settings; there is nothing to do\n",
            moved.root.display()
        ),
        false => "the config has today's form; there is nothing to do\n".to_owned(),
    };
    if !moved.old.is_empty() {
        text.push_str(&list(
            "Nothing reads these old files, so delete them:",
            &moved.old,
        ));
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
    let count = |outcome| {
        checks
            .iter()
            .filter(|check| check.outcome == outcome)
            .count()
    };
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
            let (old, new) = (
                only(&change.old, &change.new),
                only(&change.new, &change.old),
            );
            let _ = writeln!(text, "      {}: {old} -> {new}", change.what);
        }
    }
}

/// The lines of `one` that `other` lacks, which is what a reader looks for.
fn only(one: &str, other: &str) -> String {
    let lines = one
        .split('\n')
        .filter(|line| !other.split('\n').any(|other| other == *line));
    short(&lines.collect::<Vec<_>>().join(" "))
}

/// One line of a value.
fn short(value: &str) -> String {
    match value.char_indices().nth(VALUE) {
        _ if value.is_empty() => "none".to_owned(),
        Some((end, _)) => format!("{}…", &value[..end]),
        None => value.to_owned(),
    }
}

fn notes(moved: &Moved, text: &mut String) {
    let titles = [
        (NoteKind::ByHand, "Not carried over, and yours to do"),
        (
            NoteKind::SwitchedOff,
            "Switched off, because the old config had no built-in check of this kind there",
        ),
        (
            NoteKind::Changed,
            "Carried over, and a little different now",
        ),
        (NoteKind::Dropped, "Gone, and nothing needs it"),
        (NoteKind::Comment, "Comments that found no place"),
    ];
    for (kind, title) in titles {
        let of_kind: Vec<_> = moved
            .notes
            .iter()
            .filter(|note| note.kind == kind)
            .collect();
        if of_kind.is_empty() {
            continue;
        }
        let _ = writeln!(text, "\n{title}:");
        for (note, places) in together(&of_kind) {
            let old = match note.old.as_str() {
                "" => String::new(),
                _ if places.len() > 1 && kind != NoteKind::Comment => "\n    ".to_owned(),
                old => format!("{}\n    ", old.replace('\n', "\n    ")),
            };
            let _ = writeln!(text, "  {}{old}{}", places.join(", "), note.text);
        }
    }
}

/// Each text once, with every place that it is about.
fn together<'a>(notes: &[&'a Note]) -> Vec<(&'a Note, Vec<String>)> {
    let mut all: Vec<(&Note, Vec<String>)> = Vec::new();
    for note in notes {
        let place = match (&note.file, note.line) {
            (Some(file), Some(line)) => format!("{}:{line}: ", file.display()),
            (Some(file), None) => format!("{}: ", file.display()),
            _ => String::new(),
        };
        // The words of a comment are what a reader needs, not the place where it stood.
        let words = |of: &Note| (of.kind == NoteKind::Comment).then(|| of.old.clone());
        let same = |other: &&mut (&Note, Vec<String>)| {
            other.0.text == note.text && words(other.0) == words(note)
        };
        match all.iter_mut().find(same) {
            Some((_, places)) => places.push(place),
            None => all.push((note, vec![place])),
        }
    }
    for (_, places) in &mut all {
        // Only the last one ends with its colon.
        let last = places.len() - 1;
        for place in &mut places[..last] {
            place.truncate(place.len().saturating_sub(2));
        }
    }
    all
}
