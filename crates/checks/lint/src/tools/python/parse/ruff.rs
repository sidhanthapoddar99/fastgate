//! `ruff check --output-format json`: one array of findings, each with its rule code, place and fix.

use fastgate_diag::findings::finding::{Finding, Fix, Level, Place};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    code: Option<String>,
    filename: String,
    location: Option<Spot>,
    message: String,
    fix: Option<FixItem>,
    #[serde(rename = "cell")]
    _cell: Option<u32>,
    #[serde(rename = "end_location")]
    _end_location: Option<Spot>,
    #[serde(rename = "name")]
    _name: Option<String>,
    #[serde(rename = "noqa_row")]
    _noqa_row: Option<u32>,
    severity: Option<String>,
    #[serde(rename = "url")]
    _url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spot {
    row: u32,
    column: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixItem {
    applicability: String,
    #[serde(rename = "edits")]
    _edits: Option<Vec<Edit>>,
    #[serde(rename = "message")]
    _message: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    #[serde(rename = "content")]
    _content: String,
    #[serde(rename = "end_location")]
    _end_location: Spot,
    #[serde(rename = "location")]
    _location: Spot,
}

pub(super) fn read(stdout: &str, place: Place<'_>) -> Result<Vec<Finding>, String> {
    let items: Vec<Item> = serde_json::from_str(stdout).map_err(crate::parse::json_error)?;
    items.into_iter().map(|i| finding(i, place)).collect()
}

fn finding(i: Item, place: Place<'_>) -> Result<Finding, String> {
    if i.location
        .as_ref()
        .is_some_and(|s| s.row == 0 || s.column == 0)
    {
        return Err("a Ruff location is not one-based".into());
    }
    let level = match i.severity.as_deref() {
        Some("error") | None => Level::Error,
        Some("warning") => Level::Warning,
        _ => return Err("an unknown Ruff severity".to_owned()),
    };
    let fix = match i.fix.as_ref().map(|f| f.applicability.as_str()) {
        Some("safe") => Fix::Safe,
        Some("unsafe") => Fix::Unsafe,
        // `display-only` is shown but never applied.
        Some("display-only") | None => Fix::None,
        _ => return Err("an unknown Ruff fix applicability".to_owned()),
    };
    Ok(Finding {
        file: Some(place.file(&i.filename)),
        line: i.location.as_ref().map(|l| l.row),
        column: i.location.as_ref().map(|l| l.column),
        // A syntax error has no rule code.
        rule: i.code,
        level,
        message: i.message,
        fix,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn reads_ruff_0_17_json() {
        let place = Place {
            root: Path::new("/tmp/fx"),
            cwd: Path::new("/tmp/fx"),
        };
        let text = include_str!("../../../../tests/fixtures/ruff-0.17.6.json");
        let found = read(text, place).expect("read");
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].file.as_deref(), Some("bad.py"));
        assert_eq!((found[0].line, found[0].column), (Some(1), Some(8)));
        assert_eq!(found[0].rule.as_deref(), Some("F401"));
        assert_eq!(found[0].fix, Fix::Safe);
        assert_eq!(found[1].fix, Fix::Unsafe);
        assert_eq!(found[2].rule.as_deref(), Some("F821"));
        assert_eq!(found[2].fix, Fix::None);
        assert_eq!(read("[]", place).expect("empty"), vec![]);
        assert!(read("error: bad config", place).is_err());
    }
}
