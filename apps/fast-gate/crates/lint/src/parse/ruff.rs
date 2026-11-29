//! `ruff check --output-format json`: one array of findings, each with its rule code, place and fix.

use crate::finding::{Finding, Fix, Level, Place};
use serde::Deserialize;

#[derive(Deserialize)]
struct Item {
    code: Option<String>,
    filename: String,
    location: Option<Spot>,
    message: String,
    fix: Option<FixItem>,
}

#[derive(Deserialize)]
struct Spot {
    row: u32,
    column: u32,
}

#[derive(Deserialize)]
struct FixItem {
    applicability: String,
}

pub(super) fn read(stdout: &str, place: Place<'_>) -> Result<Vec<Finding>, String> {
    let items: Vec<Item> = serde_json::from_str(stdout).map_err(|e| e.to_string())?;
    Ok(items.into_iter().map(|i| finding(i, place)).collect())
}

fn finding(i: Item, place: Place<'_>) -> Finding {
    let fix = match i.fix.as_ref().map(|f| f.applicability.as_str()) {
        Some("safe") => Fix::Safe,
        Some("unsafe") => Fix::Unsafe,
        // `display-only` is shown but never applied.
        Some(_) | None => Fix::None,
    };
    Finding {
        file: Some(place.file(&i.filename)),
        line: i.location.as_ref().map(|l| l.row),
        column: i.location.as_ref().map(|l| l.column),
        // A syntax error has no rule code.
        rule: i.code,
        level: Level::Error,
        message: i.message,
        fix,
    }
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
        let text = include_str!("../../tests/fixtures/ruff-0.17.6.json");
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
