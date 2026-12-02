//! The pinned ty command emits SARIF diagnostics and a separate native source inventory.

mod progress;

use super::{Output, Report, json_error};
use crate::finding::{Finding, Level, Place};
use serde::Deserialize;
use std::path::{Component, Path};

pub(super) fn read(out: &Output, place: Place<'_>) -> Result<Report, String> {
    let document: Document = serde_json::from_str(&out.stdout).map_err(json_error)?;
    let [run] = document.runs.as_slice() else {
        return Err("expected one ty SARIF run".into());
    };
    if document.version != "2.1.0" || run.tool.driver.name != "ty" {
        return Err("expected a ty SARIF 2.1.0 report".into());
    }
    let findings = run
        .results
        .iter()
        .map(|item| item.finding(place))
        .collect::<Result<_, _>>()?;
    let inventory = progress::read(&out.stderr)?;
    Ok(Report {
        findings,
        checked: Some(inventory.sources.len()),
        sources: inventory.sources,
        dependencies: inventory.roots,
    })
}

#[derive(Deserialize)]
struct Document {
    version: String,
    runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    tool: Tool,
    results: Vec<Item>,
}

#[derive(Deserialize)]
struct Tool {
    driver: Driver,
}

#[derive(Deserialize)]
struct Driver {
    name: String,
}

#[derive(Deserialize)]
struct Message {
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    rule_id: String,
    level: String,
    message: Message,
    #[serde(default)]
    locations: Vec<Location>,
}

impl Item {
    fn finding(&self, place: Place<'_>) -> Result<Finding, String> {
        if self.rule_id.is_empty() || self.message.text.is_empty() {
            return Err("a ty finding has no rule or message".into());
        }
        let level = match self.level.as_str() {
            "error" => Level::Error,
            "warning" => Level::Warning,
            "note" => Level::Note,
            _ => return Err("unknown ty severity".into()),
        };
        let mut finding = Finding::new(level, &self.message.text);
        finding.rule = Some(self.rule_id.clone());
        if let Some(location) = self.locations.first() {
            let physical = &location.physical_location;
            let path = file_path(&physical.artifact_location.uri)?;
            finding.file = Some(place.file(&path));
            if let Some(region) = &physical.region {
                finding.line = checked_coordinate(region.start_line)?;
                finding.column = checked_coordinate(region.start_column)?;
            }
        }
        Ok(finding)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    physical_location: Physical,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Physical {
    artifact_location: Artifact,
    region: Option<Region>,
}

#[derive(Deserialize)]
struct Artifact {
    uri: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Region {
    start_line: Option<u32>,
    start_column: Option<u32>,
}

fn checked_coordinate(value: Option<u32>) -> Result<Option<u32>, String> {
    if value == Some(0) {
        return Err("zero in a one-based ty diagnostic location".into());
    }
    Ok(value)
}

/// ty uses absolute local file URIs. Decode percent escapes before checking the path.
fn file_path(uri: &str) -> Result<String, String> {
    let invalid = || "invalid local file URI in the ty report".to_owned();
    let raw = uri.strip_prefix("file://").ok_or_else(invalid)?;
    if !raw.starts_with('/') || raw.starts_with("//") || raw.contains(['?', '#']) {
        return Err(invalid());
    }
    let mut bytes = Vec::with_capacity(raw.len());
    let mut rest = raw.bytes();
    while let Some(byte) = rest.next() {
        let byte = if byte == b'%' {
            let digits = [
                rest.next().ok_or_else(invalid)?,
                rest.next().ok_or_else(invalid)?,
            ];
            let hex = std::str::from_utf8(&digits).map_err(|_| invalid())?;
            if !digits.iter().all(u8::is_ascii_hexdigit) {
                return Err(invalid());
            }
            let decoded = u8::from_str_radix(hex, 16).map_err(|_| invalid())?;
            if decoded == b'/' {
                return Err(invalid());
            }
            decoded
        } else {
            byte
        };
        bytes.push(byte);
    }
    let path = String::from_utf8(bytes).map_err(|_| invalid())?;
    if path.contains(['\0', '\n', '\r'])
        || Path::new(&path)
            .components()
            .any(|c| c == Component::ParentDir)
    {
        return Err(invalid());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::file_path;

    #[test]
    fn a_ty_uri_decodes_a_local_filename_and_rejects_other_locations() {
        assert_eq!(
            file_path("file:///p/a%20%C3%BC%23.py").as_deref(),
            Ok("/p/a ü#.py")
        );
        for foreign in [
            "file://host/p/a.py",
            "file:///p/%2E%2E/a.py",
            "file:///p/a%2F.py",
            "file:///p/a%.py",
            "file:///p/a%00.py",
            "file:///p/a.py?x",
        ] {
            assert!(file_path(foreign).is_err(), "{foreign}");
        }
    }
}
