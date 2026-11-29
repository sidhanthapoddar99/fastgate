//! The findings as SARIF 2.1.0, the format CI systems and code scanning read: one run per unit,
//! named by its tool and version, one result per finding.

use crate::finding::{Finding, Level};
use crate::result::UnitResult;
use serde_json::{Value, json};

/// The SARIF version written.
pub const VERSION: &str = "2.1.0";

const SCHEMA: &str = "https://json.schemastore.org/sarif-2.1.0.json";

/// One SARIF log for every unit that ran. A unit that did not run has no run in the log, because
/// SARIF has no way to say "not checked"; the caller reports it.
pub fn log(results: &[UnitResult]) -> Value {
    let runs: Vec<Value> = results
        .iter()
        .filter(|r| r.version.is_some())
        .map(run)
        .collect();
    json!({ "$schema": SCHEMA, "version": VERSION, "runs": runs })
}

fn run(r: &UnitResult) -> Value {
    json!({
        "tool": { "driver": {
            "name": r.tool.name(),
            "version": r.version,
        }},
        "automationDetails": { "id": format!("fast-gate/{}", r.name) },
        "results": r.findings.iter().map(result).collect::<Vec<_>>(),
    })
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
        let mut physical = json!({ "artifactLocation": { "uri": file } });
        if !region.is_empty() {
            physical["region"] = Value::Object(region);
        }
        v["locations"] = json!([{ "physicalLocation": physical }]);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::Tool;

    #[test]
    fn each_unit_that_ran_is_a_run_and_each_finding_a_result() {
        let mut ran = UnitResult::new("api-ruff", Tool::Ruff);
        ran.version = Some("0.17.6".into());
        let mut f = Finding::new(Level::Error, "`os` imported but unused");
        f.file = Some("apps/api/a.py".into());
        f.line = Some(1);
        f.column = Some(8);
        f.rule = Some("F401".into());
        ran.findings.push(f);
        ran.findings.push(Finding::new(Level::Warning, "run-wide"));
        let not_run = UnitResult::new("web-tsc", Tool::Tsc);
        let log = log(&[ran, not_run]);
        assert_eq!(log["version"], "2.1.0");
        let runs = log["runs"].as_array().expect("runs");
        assert_eq!(runs.len(), 1, "a unit that did not run has no run");
        assert_eq!(runs[0]["tool"]["driver"]["version"], "0.17.6");
        let results = runs[0]["results"].as_array().expect("results");
        assert_eq!(results[0]["ruleId"], "F401");
        let place = &results[0]["locations"][0]["physicalLocation"];
        assert_eq!(place["artifactLocation"]["uri"], "apps/api/a.py");
        assert_eq!(place["region"]["startColumn"], 8);
        assert!(results[1].get("locations").is_none());
        assert_eq!(results[1]["level"], "warning");
    }
}
