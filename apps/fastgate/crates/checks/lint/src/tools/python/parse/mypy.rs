//! `mypy -O json`: one JSON object per line. mypy counts columns from 0; the format counts from 1.

use fastgate_diag::findings::finding::{Finding, Fix, Level, Place};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    file: String,
    line: i64,
    column: i64,
    #[serde(rename = "end_line")]
    _end_line: Option<i64>,
    #[serde(rename = "end_column")]
    _end_column: Option<i64>,
    message: String,
    hint: Option<String>,
    code: Option<String>,
    severity: String,
}

pub(super) fn read(stdout: &str, place: Place<'_>) -> Result<Vec<Finding>, String> {
    stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let item: Item = serde_json::from_str(l).map_err(crate::parse::json_error)?;
            finding(item, place)
        })
        .collect()
}

fn finding(i: Item, place: Place<'_>) -> Result<Finding, String> {
    let level = match i.severity.as_str() {
        "error" => Level::Error,
        "warning" => Level::Warning,
        "note" => Level::Note,
        _ => return Err("an unknown severity".to_owned()),
    };
    let mut message = i.message;
    if let Some(hint) = i.hint.filter(|h| !h.is_empty()) {
        message.push('\n');
        message.push_str(&hint);
    }
    Ok(Finding {
        file: Some(place.file(&i.file)),
        line: u32::try_from(i.line).ok().filter(|l| *l > 0),
        column: u32::try_from(i.column).ok().and_then(|c| c.checked_add(1)),
        rule: i.code,
        level,
        message,
        fix: Fix::None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn reads_mypy_2_4_json_lines() {
        let place = Place {
            root: Path::new("/p"),
            cwd: Path::new("/p/api"),
        };
        let text = include_str!("../../../../tests/fixtures/mypy-2.4.1.jsonl");
        let found = read(text, place).expect("read");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].file.as_deref(), Some("api/typed.py"));
        assert_eq!((found[0].line, found[0].column), (Some(2), Some(12)));
        assert_eq!(found[0].rule.as_deref(), Some("return-value"));
        assert_eq!(found[1].level, Level::Error);
        assert_eq!(read("", place).expect("clean"), vec![]);
        assert!(read("app/x.py:1: error: no json", place).is_err());
    }

    #[test]
    fn a_note_does_not_fail_and_an_unknown_severity_is_unreadable() {
        let place = Place {
            root: Path::new("/p"),
            cwd: Path::new("/p"),
        };
        let note = r#"{"file": "a.py", "line": -1, "column": -1, "message": "m", "hint": "h", "code": null, "severity": "note"}"#;
        let found = read(note, place).expect("note");
        assert_eq!(found[0].level, Level::Note);
        assert_eq!((found[0].line, found[0].column), (None, None));
        assert_eq!(found[0].message, "m\nh");
        let odd = note.replace("note", "fatal");
        assert!(read(&odd, place).is_err());
    }
}
