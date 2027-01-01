//! A diagnostic as a person reads it on stderr, and as a JSON object inside a command's document.
//!
//! The text form is `error[FG….]: <cause>`, then the location, the notes and `hint: run <next>`.
//! Every diagnostic gets a hint: when neither the occurrence nor its code names a next command,
//! the hint is `fastgate explain <code>`, whose long form says how to fix it.

use super::folder;
use fastgate_diag::{Cost, Diagnostic, ExitClass, Location, Severity};
use serde::Serialize;
use serde_json::Value;
use std::fmt::Write;

/// The next command this diagnostic's hint names: the occurrence's, else the code's, else
/// `fastgate explain <code>`.
pub(crate) fn hint(d: &Diagnostic) -> String {
    d.next_command().map_or_else(
        || format!("fastgate explain {}", d.code.id),
        |next| folder::command(next).into_owned(),
    )
}

/// The word a severity prints as.
pub(crate) fn severity_word(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    }
}

/// `file:line:column (key)`, with each part present only when known.
pub(crate) fn location(loc: &Location) -> String {
    let mut out = loc.file.display().to_string();
    if let Some(line) = loc.line {
        let _ = write!(out, ":{line}");
        if let Some(column) = loc.column {
            let _ = write!(out, ":{column}");
        }
    }
    if let Some(key) = &loc.key {
        let _ = write!(out, " ({key})");
    }
    out
}

/// The full text form, ending in a newline.
pub(crate) fn text(d: &Diagnostic) -> String {
    let mut out = format!(
        "{}[{}]: {}\n",
        severity_word(d.severity),
        d.code.id,
        d.cause
    );
    if let Some(loc) = &d.location {
        let _ = writeln!(out, "  --> {}", location(loc));
    }
    for note in &d.notes {
        let _ = writeln!(out, "  = note: {note}");
    }
    if let Some(ms) = d.waited_ms {
        let time = fastgate_base::format::duration(ms);
        let _ = writeln!(out, "  = note: this run waited {time} for it in all");
    }
    let _ = writeln!(out, "  hint: run {}", hint(d));
    out
}

/// The JSON form of one diagnostic. Fields are only ever added, never renamed or removed.
#[derive(Debug, Serialize)]
pub(crate) struct Json<'a> {
    pub code: &'static str,
    pub severity: Severity,
    pub exit_class: ExitClass,
    /// The code's one-line title.
    pub title: &'static str,
    pub cause: &'a str,
    pub location: Option<JsonLocation>,
    /// The command to run next, never empty: see [`hint`].
    pub next: String,
    pub notes: &'a [String],
    /// The words of the tool that failed, without fastgate's sentence around them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_error: Option<&'a str>,
    /// How long the run waited in all for what a warning names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waited_ms: Option<u64>,
    /// The check that a warning holds for until that check runs again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<&'a str>,
    /// What it is about, in words that are the same in every run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<&'a str>,
    /// What it costs, when that was measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<Cost>,
    /// The same diagnostic as [`text`] prints it, so a reader needs no second call.
    pub rendered: String,
}

/// A location in JSON. The path is rendered lossily, so an error always reaches its reader; a byte
/// that is not UTF-8 shows as the replacement mark, which shows the loss.
#[derive(Debug, Serialize)]
pub(crate) struct JsonLocation {
    pub file: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub key: Option<String>,
}

impl From<&Location> for JsonLocation {
    fn from(l: &Location) -> Self {
        Self {
            file: l.file.to_string_lossy().into_owned(),
            line: l.line,
            column: l.column,
            key: l.key.clone(),
        }
    }
}

/// The JSON view of one diagnostic.
pub(crate) fn json(d: &Diagnostic) -> Json<'_> {
    let followed = d.followed.as_deref();
    Json {
        code: d.code.id,
        severity: d.severity,
        exit_class: d.code.exit,
        title: d.code.title,
        cause: &d.cause,
        location: d.location.as_ref().map(JsonLocation::from),
        next: hint(d),
        notes: &d.notes,
        tool_error: d.tool_error.as_deref(),
        waited_ms: d.waited_ms,
        check: followed.and_then(|of| of.check.as_deref()),
        about: followed.and_then(|of| of.about.as_deref()),
        cost: followed.and_then(|of| of.cost),
        rendered: text(d),
    }
}

/// Puts more notes before those of a diagnostic that a document already holds.
pub(crate) fn note_first(diagnostic: &mut Value, more: &[String]) {
    let Some(notes) = diagnostic["notes"].as_array_mut() else {
        return;
    };
    notes.splice(0..0, more.iter().map(|note| Value::from(note.as_str())));
    let Some(rendered) = diagnostic["rendered"].as_str() else {
        return;
    };
    let after = ["  = note: ", "  hint: "].map(|start| rendered.find(start));
    let at = after.into_iter().flatten().min().unwrap_or(rendered.len());
    let lines: String = more
        .iter()
        .map(|note| format!("  = note: {note}\n"))
        .collect();
    let (before, rest) = rendered.split_at(at);
    diagnostic["rendered"] = format!("{before}{lines}{rest}").into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::codes;

    #[test]
    fn notes_that_come_later_read_as_if_they_had_been_there_first() {
        for own in [vec![], vec!["one fact"]] {
            let error = || Diagnostic::error(&codes::cli::USAGE, "bad flag");
            let noted = |notes: &[&str]| notes.iter().fold(error(), |d, note| d.note(*note));
            let mut late = serde_json::to_value(json(&noted(&own))).expect("JSON");
            note_first(&mut late, &["first".into(), "second".into()]);
            let whole = [&["first", "second"], &own[..]].concat();
            assert_eq!(
                late,
                serde_json::to_value(json(&noted(&whole))).expect("JSON")
            );
        }
    }

    #[test]
    fn text_has_cause_location_notes_and_hint() {
        let d = Diagnostic::error(&codes::cli::USAGE, "bad flag")
            .at(Location::file(".fastgate/boundaries/api.yaml")
                .at(3, 7)
                .key("test.unit"))
            .note("one fact");
        assert_eq!(
            text(&d),
            "error[FG1001]: bad flag\n  --> .fastgate/boundaries/api.yaml:3:7 (test.unit)\n  = note: one fact\n  hint: run fastgate --help\n"
        );
    }

    #[test]
    fn a_code_without_next_hints_at_explain() {
        static NO_NEXT: fastgate_diag::Code = fastgate_diag::Code {
            id: "FG1998",
            exit: ExitClass::CouldNotRun,
            title: "t",
            explain: "e",
            next: None,
        };
        let d = Diagnostic::warning(&NO_NEXT, "odd");
        assert_eq!(hint(&d), "fastgate explain FG1998");
        assert!(text(&d).starts_with("warning[FG1998]: odd\n"));
    }

    #[test]
    fn the_occurrence_next_beats_the_code_next() {
        let d = Diagnostic::error(&codes::cli::USAGE, "x").next("fastgate check");
        assert_eq!(json(&d).next, "fastgate check");
    }
}
