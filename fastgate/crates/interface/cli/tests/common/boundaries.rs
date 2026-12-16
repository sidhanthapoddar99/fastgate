//! Test fixtures with one project-wide group of tests. Selection fixtures declare their
//! narrower boundaries directly. This helper only returns text, so the caller still controls
//! exactly when a fixture writes and commits its config.

use std::path::Path;

pub(crate) fn write_project(path: impl AsRef<Path>, text: impl AsRef<str>) -> std::io::Result<()> {
    std::fs::write(path, bounded(text))
}

pub(crate) fn bounded(text: impl AsRef<str>) -> String {
    let text = text.as_ref();
    let Ok(document) = toml::from_str::<toml::Table>(text) else {
        return text.to_owned();
    };
    let paths = if document.contains_key("rule") || document.contains_key("boundary") {
        // A fixture with explicit rules needs those rules to keep deciding the changed paths.
        "fastgate.toml"
    } else {
        "**"
    };
    let mut result = text.to_owned();
    let mut added = false;
    if let Some(targets) = document.get("target").and_then(toml::Value::as_table) {
        for (name, item) in targets {
            if item.get("boundary").is_some() {
                continue;
            }
            let header = format!("[target.{name}]");
            if !result.contains(&header) {
                continue;
            }
            result = result.replacen(&header, &format!("{header}\nboundary = 'fixture'"), 1);
            added = true;
        }
    }
    let existing = document.get("boundary");
    if (added || existing.is_none()) && existing.and_then(|map| map.get("fixture")).is_none() {
        let at = result.find("[target.").unwrap_or(result.len());
        result.insert_str(at, &format!("\n[boundary.fixture]\npaths = ['{paths}']\n"));
    }
    result
}
