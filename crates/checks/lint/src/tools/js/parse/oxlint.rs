//! `oxlint -f json`: one object whose `diagnostics` list the findings, each placed by its first
//! label, and whose `number_of_files` counts the files it checked. The report does not say whether
//! a finding has a fix.

use crate::parse::Report;
use fastgate_diag::findings::finding::{Finding, Fix, Level, Place};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Json {
    diagnostics: Vec<Item>,
    number_of_files: usize,
    #[serde(rename = "number_of_rules")]
    _number_of_rules: Option<usize>,
    #[serde(rename = "threads_count")]
    _threads_count: Option<usize>,
    #[serde(rename = "start_time")]
    _start_time: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    message: String,
    code: Option<String>,
    severity: String,
    help: Option<String>,
    #[serde(rename = "url")]
    _url: Option<String>,
    filename: String,
    #[serde(default)]
    labels: Vec<Label>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Label {
    span: Span,
    #[serde(rename = "label")]
    _label: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Span {
    line: u32,
    column: u32,
    #[serde(rename = "offset")]
    _offset: Option<u32>,
    #[serde(rename = "length")]
    _length: Option<u32>,
}

pub(super) fn read(stdout: &str, place: Place<'_>) -> Result<Report, String> {
    let json: Json = serde_json::from_str(stdout).map_err(crate::parse::json_error)?;
    let findings = json
        .diagnostics
        .into_iter()
        .map(|i| finding(i, place))
        .collect::<Result<_, _>>()?;
    Ok(Report {
        findings,
        checked: Some(json.number_of_files),
        ..Report::default()
    })
}

fn finding(i: Item, place: Place<'_>) -> Result<Finding, String> {
    let level = match i.severity.as_str() {
        "error" => Level::Error,
        "warning" => Level::Warning,
        "advice" => Level::Note,
        _ => return Err("an unknown severity".to_owned()),
    };
    let mut message = i.message;
    if let Some(help) = i.help.filter(|h| !h.is_empty()) {
        message.push_str("\nhelp: ");
        message.push_str(&help);
    }
    if i.labels
        .iter()
        .any(|l| l.span.line == 0 || l.span.column == 0)
    {
        return Err("an invalid oxlint location".to_owned());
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
        let text = include_str!("../../../../tests/fixtures/oxlint-1.95.0.json");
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
