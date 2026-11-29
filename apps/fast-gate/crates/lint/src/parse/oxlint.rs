//! `oxlint -f json`: one object whose `diagnostics` list the findings, each placed by its first
//! label, and whose `number_of_files` counts the files it checked. The report does not say whether
//! a finding has a fix.

use super::Report;
use crate::finding::{Finding, Fix, Level, Place};
use serde::Deserialize;

#[derive(Deserialize)]
struct Json {
    diagnostics: Vec<Item>,
    number_of_files: usize,
}

#[derive(Deserialize)]
struct Item {
    message: String,
    code: Option<String>,
    severity: String,
    help: Option<String>,
    filename: String,
    #[serde(default)]
    labels: Vec<Label>,
}

#[derive(Deserialize)]
struct Label {
    span: Span,
}

#[derive(Deserialize)]
struct Span {
    line: u32,
    column: u32,
}

pub(super) fn read(stdout: &str, place: Place<'_>) -> Result<Report, String> {
    let json: Json = serde_json::from_str(stdout).map_err(|e| e.to_string())?;
    let findings = json
        .diagnostics
        .into_iter()
        .map(|i| finding(i, place))
        .collect::<Result<_, _>>()?;
    Ok(Report {
        findings,
        checked: Some(json.number_of_files),
    })
}

fn finding(i: Item, place: Place<'_>) -> Result<Finding, String> {
    let level = match i.severity.as_str() {
        "error" => Level::Error,
        "warning" => Level::Warning,
        "advice" => Level::Note,
        other => return Err(format!("an unknown severity `{other}`")),
    };
    let mut message = i.message;
    if let Some(help) = i.help.filter(|h| !h.is_empty()) {
        message.push_str("\nhelp: ");
        message.push_str(&help);
    }
    let span = i.labels.first().map(|l| &l.span);
    Ok(Finding {
        file: Some(place.file(&i.filename)),
        line: span.map(|s| s.line),
        column: span.map(|s| s.column),
        rule: i.code,
        level,
        message,
        fix: Fix::Unknown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn reads_oxlint_1_95_json() {
        let place = Place {
            root: Path::new("/p"),
            cwd: Path::new("/p/apps/web"),
        };
        let text = include_str!("../../tests/fixtures/oxlint-1.95.0.json");
        let report = read(text, place).expect("read");
        let found = report.findings;
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].file.as_deref(), Some("apps/web/src/bad.ts"));
        assert_eq!((found[0].line, found[0].column), (Some(2), Some(10)));
        assert_eq!(found[0].rule.as_deref(), Some("eslint(use-isnan)"));
        assert!(
            found[0]
                .message
                .ends_with("help: Use the `isNaN` function to compare with NaN.")
        );
        assert_eq!(found[1].level, Level::Error);
        let clean = r#"{ "diagnostics": [], "number_of_files": 2 }"#;
        assert_eq!(read(clean, place).expect("clean").checked, Some(2));
        assert!(read("Failed to parse config", place).is_err());
    }
}
