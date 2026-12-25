//! The pinned ty command emits SARIF diagnostics and a separate native source inventory.

mod progress;

use crate::parse::{Report, json_error};
use fastgate_diag::findings::finding::{Finding, Level, Place};
use fastgate_exec::process::capture::Output;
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
        ..Report::default()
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
    let path = drive_path(
        String::from_utf8(bytes).map_err(|_| invalid())?,
        cfg!(windows),
    );
    if path.contains(['\0', '\n', '\r'])
        || Path::new(&path)
            .components()
            .any(|c| c == Component::ParentDir)
    {
        return Err(invalid());
    }
    Ok(path)
}

/// A Windows file URI writes a drive path after the slash that ends its empty authority, as in
/// `file:///C:/p/a.py`; the path on Windows is `C:/p/a.py`.
fn drive_path(path: String, windows: bool) -> String {
    match path.as_bytes() {
        [b'/', drive, b':', ..] if windows && drive.is_ascii_alphabetic() => path[1..].to_owned(),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use super::{drive_path, file_path};
    use crate::parse;
    use fastgate_diag::findings::finding::{Level, Place};
    use fastgate_exec::process::capture::Output;
    use fastgate_workspace::check::Tool;
    use std::path::Path;

    /// ty's inventory of one checked file, named by an absolute path on this platform.
    fn inventory() -> String {
        let file = if cfg!(windows) {
            "C:/p/a.py"
        } else {
            "/p/a.py"
        };
        format!(
            "2026-01-01 12:00:00.000 INFO Indexed 1 file(s) in 0.001s\n\
             2026-01-01 12:00:00.000 DEBUG Checking file '{file}'\n\
             2026-01-01 12:00:00.000 DEBUG Checking all files took 0.001s\n"
        )
    }

    fn report(code: i32, level: &str, stderr: &str) -> Result<parse::Report, String> {
        let item = serde_json::json!({
            "ruleId": "example",
            "level": level,
            "message": {"text": "example diagnostic"},
        });
        let output = Output {
            code: Some(code),
            stdout: serde_json::json!({
                "version": "2.1.0",
                "runs": [{"tool": {"driver": {"name": "ty"}}, "results": [item]}],
            })
            .to_string(),
            stderr: stderr.to_owned(),
        };
        let place = Place {
            root: Path::new("/p"),
            cwd: Path::new("/p"),
        };
        crate::tools::report_tests::read(Tool::Ty, &output, place)
    }

    #[test]
    fn a_ty_warning_fails_and_a_note_keeps_its_severity() {
        let warning = report(1, "warning", &inventory()).expect("warnings fail");
        assert_eq!(warning.findings[0].level, Level::Warning);
        assert_eq!(warning.findings[1].level, Level::Error);
        assert_eq!(
            warning.findings[1].message,
            "1 ty warning(s) fail this check"
        );
        assert!(report(0, "warning", &inventory()).is_err());

        let note = report(0, "note", &inventory()).expect("a note does not fail");
        assert_eq!(note.findings[0].level, Level::Note);
    }

    #[test]
    fn ty_refuses_runtime_failures_and_passes_by_its_remarks() {
        for exit in [2, 101] {
            assert!(report(exit, "error", &inventory()).is_err());
        }
        let with = |line: &str| report(0, "note", &format!("{line}\n{}", inventory()));
        let stamp = "2026-01-01 12:00:00.000";
        assert!(with(&format!("{stamp} ERROR a failure")).is_err());
        for remark in [
            &format!("{stamp} WARN Ignoring the `tool.ty` section"),
            "a line without a stamp",
        ] {
            assert!(with(remark).is_ok(), "{remark}");
            assert!(report(0, "note", remark).is_err(), "no proof: {remark}");
        }
    }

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

    #[test]
    fn a_windows_file_uri_names_its_drive_path() {
        assert_eq!(drive_path("/C:/p/a.py".into(), true), "C:/p/a.py");
        assert_eq!(drive_path("/C:/p/a.py".into(), false), "/C:/p/a.py");
        assert_eq!(drive_path("/p/a.py".into(), true), "/p/a.py");
        assert_eq!(drive_path("/1:/p".into(), true), "/1:/p");
    }
}
