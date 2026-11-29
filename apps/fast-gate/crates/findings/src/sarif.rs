//! The findings as SARIF 2.1.0, the format CI systems and code scanning read: one run per unit,
//! named by its checker and version, one result per finding.
//!
//! Every unit has a run, and its invocation says whether the checker finished: a unit that did not
//! run is `executionSuccessful: false` with the reasons as notifications, so no reader takes its
//! empty result list for a clean scan. The status decides this, never another field.

use crate::finding::{Finding, Level};
use crate::result::{Status, UnitResult};
use fast_gate_diag::Severity;
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, json};
use std::io::Read;

/// The SARIF version written.
pub const VERSION: &str = "2.1.0";

const SCHEMA: &str = "https://json.schemastore.org/sarif-2.1.0.json";

/// One SARIF log with a run for every unit.
pub fn log(results: &[UnitResult]) -> Value {
    let runs: Vec<Value> = results.iter().map(run).collect();
    json!({ "$schema": SCHEMA, "version": VERSION, "runs": runs })
}

/// Recognizes one report of the given kind by its fast-gate run ID and SARIF structure.
pub fn is_log_for(report: impl Read, unit: &str, tool: &str) -> bool {
    let Ok(log) = serde_json::from_reader::<_, LogIdentity>(report) else {
        return false;
    };
    let [run] = log.runs;
    log.schema == SCHEMA
        && log.version == VERSION
        && run.automation_details.id == format!("fast-gate/{unit}")
        && run.tool.driver.name == tool
}

// Consume the document without retaining its findings or imposing a size the writer lacks.
#[derive(Deserialize)]
struct LogIdentity {
    #[serde(rename = "$schema")]
    schema: String,
    version: String,
    runs: [RunIdentity; 1],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunIdentity {
    automation_details: AutomationIdentity,
    tool: ToolIdentity,
    #[serde(rename = "invocations")]
    _invocations: [InvocationIdentity; 1],
    #[serde(rename = "results")]
    _results: Vec<IgnoredAny>,
}

#[derive(Deserialize)]
struct AutomationIdentity {
    id: String,
}

#[derive(Deserialize)]
struct ToolIdentity {
    driver: DriverIdentity,
}

#[derive(Deserialize)]
struct DriverIdentity {
    name: String,
}

#[derive(Deserialize)]
struct InvocationIdentity {
    #[serde(rename = "executionSuccessful")]
    _execution_successful: bool,
}

fn run(r: &UnitResult) -> Value {
    let mut driver = json!({ "name": r.tool });
    if let Some(v) = &r.version {
        driver["version"] = json!(v);
    }
    json!({
        "tool": { "driver": driver },
        "automationDetails": { "id": format!("fast-gate/{}", r.name) },
        "invocations": [invocation(r)],
        "results": r.findings().iter().map(result).collect::<Vec<_>>(),
    })
}

fn invocation(r: &UnitResult) -> Value {
    let notes: Vec<Value> = r
        .problems()
        .iter()
        .map(|d| {
            let level = if d.severity == Severity::Error {
                "error"
            } else {
                "warning"
            };
            json!({ "level": level, "message": { "text": format!("{}: {}", d.code.id, d.cause) } })
        })
        .collect();
    let mut v = json!({ "executionSuccessful": r.status() != Status::NotRun });
    if !notes.is_empty() {
        v["toolExecutionNotifications"] = Value::Array(notes);
    }
    v
}

fn result(f: &Finding) -> Value {
    let level = match f.level {
        Level::Error => "error",
        Level::Warning => "warning",
        Level::Note => "note",
    };
    let mut v = json!({
        "level": level,
        "message": { "text": f.message },
    });
    if let Some(rule) = &f.rule {
        v["ruleId"] = json!(rule);
    }
    if let Some(file) = &f.file {
        let mut region = serde_json::Map::new();
        if let Some(line) = f.line {
            region.insert("startLine".into(), json!(line));
            if let Some(column) = f.column {
                region.insert("startColumn".into(), json!(column));
            }
        }
        let mut physical = json!({ "artifactLocation": { "uri": uri(file) } });
        if !region.is_empty() {
            physical["region"] = Value::Object(region);
        }
        v["locations"] = json!([{ "physicalLocation": physical }]);
    }
    v
}

/// A path as a URI reference: each byte outside RFC 3986's unreserved set and `/` percent-encoded,
/// and an absolute path, which is outside the project, as a `file://` URI.
pub fn uri(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    if path.starts_with('/') {
        out.push_str("file://");
    }
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_unit_is_a_run_and_each_finding_a_result() {
        let mut ran = UnitResult::new("api-ruff", "ruff");
        ran.version = Some("0.17.6".into());
        let mut f = Finding::new(Level::Error, "`os` imported but unused");
        f.file = Some("apps/api/a.py".into());
        f.line = Some(1);
        f.column = Some(8);
        f.rule = Some("F401".into());
        use crate::result::{Evidence, Invocation, InvocationExit};
        let files = ["apps/api/a.py".into()];
        let mut evidence = Evidence::files(ran, &files);
        evidence
            .record_invocation(Invocation {
                unit: ("api-ruff", "ruff"),
                exit: InvocationExit::Findings,
                supplied: &files,
                checked: &files,
                excluded: &[],
                dependencies: &[],
                findings: vec![f, Finding::new(Level::Warning, "run-wide")],
            })
            .expect("coverage");
        let log = log(&[evidence.finish(), UnitResult::new("web-tsc", "tsc")]);
        let runs = log["runs"].as_array().expect("runs");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["invocations"][0]["executionSuccessful"], true);
        assert_eq!(runs[1]["invocations"][0]["executionSuccessful"], false);
        let results = runs[0]["results"].as_array().expect("results");
        assert!(
            results[0].get("locations").is_none(),
            "a run-wide finding comes first"
        );
        assert_eq!(results[1]["ruleId"], "F401");
        let place = &results[1]["locations"][0]["physicalLocation"];
        assert_eq!(place["artifactLocation"]["uri"], "apps/api/a.py");
        assert_eq!(place["region"]["startColumn"], 8);
    }

    #[test]
    fn a_path_outside_the_project_is_a_file_uri() {
        assert_eq!(uri("/elsewhere/a b.ts"), "file:///elsewhere/a%20b.ts");
        assert_eq!(uri("ü.py"), "%C3%BC.py");
    }
}
