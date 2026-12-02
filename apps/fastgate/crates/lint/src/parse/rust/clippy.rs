//! Read Cargo's compiler messages and completed artifacts from a Clippy invocation.

use crate::finding::{Finding, Fix, Level, Place, lexical, slashed};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;

pub(crate) struct Clippy {
    pub success: bool,
    pub files: Vec<String>,
    pub packages: BTreeSet<String>,
    pub findings: Vec<Finding>,
}

#[derive(Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum Record {
    CompilerArtifact { package_id: String, target: Target },
    CompilerMessage { message: Message },
    BuildScriptExecuted,
    BuildFinished { success: bool },
}

#[derive(Deserialize)]
struct Target {
    src_path: String,
    kind: Vec<String>,
}

#[derive(Deserialize)]
struct Message {
    message: String,
    code: Option<Code>,
    level: String,
    spans: Vec<Span>,
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
struct Span {
    file_name: String,
    line_start: u32,
    column_start: u32,
    is_primary: bool,
}

pub(crate) fn read(
    output: &str,
    place: Place<'_>,
    selected: &BTreeSet<String>,
) -> Result<Clippy, String> {
    let mut files = BTreeSet::new();
    let mut findings = Vec::new();
    let mut packages = BTreeSet::new();
    let mut lines = output.lines().filter(|line| !line.trim().is_empty());
    while let Some(line) = lines.next() {
        match serde_json::from_str(line).map_err(super::super::json_error)? {
            Record::CompilerArtifact { package_id, target } => {
                let source = Path::new(&target.src_path);
                if !source.is_absolute() {
                    return Err("a Cargo artifact has a relative source path".into());
                }
                if selected.contains(&package_id)
                    && let Some(file) = local_path(place, &target.src_path)
                    && !target.kind.iter().any(|kind| kind == "custom-build")
                {
                    files.insert(file);
                    packages.insert(package_id);
                }
            }
            Record::CompilerMessage { message } => findings.extend(finding(message, place)?),
            Record::BuildScriptExecuted => {}
            Record::BuildFinished { success } => {
                if lines.next().is_some() {
                    return Err("Cargo output follows its build-finished record".into());
                }
                return Ok(Clippy {
                    success,
                    files: files.into_iter().collect(),
                    findings,
                    packages,
                });
            }
        }
    }
    Err("Cargo did not report build-finished".into())
}

fn finding(message: Message, place: Place<'_>) -> Result<Option<Finding>, String> {
    let level = match message.level.as_str() {
        "error" => Level::Error,
        "warning" => Level::Warning,
        "note" | "help" | "failure-note" => return Ok(None),
        _ => return Err("an unknown Rust diagnostic severity".into()),
    };
    let mut finding = Finding {
        rule: message.code.map(|code| code.code),
        fix: Fix::None,
        ..Finding::new(level, message.message)
    };
    if let Some((file, line, column)) = message.spans.iter().find_map(|span| span.primary(place)) {
        finding.file = Some(file);
        finding.line = Some(line);
        finding.column = Some(column);
    }
    Ok(Some(finding))
}

impl Span {
    fn primary(&self, place: Place<'_>) -> Option<(String, u32, u32)> {
        if !self.is_primary || self.line_start == 0 || self.column_start == 0 {
            return None;
        }
        let file = local_path(place, &self.file_name)?;
        Some((file, self.line_start, self.column_start))
    }
}

fn local_path(place: Place<'_>, path: &str) -> Option<String> {
    if path.is_empty() || path.starts_with('<') || path.contains(['\0', '\n', '\r']) {
        return None;
    }
    let path = lexical(&place.cwd.join(path));
    let relative = path.strip_prefix(place.root).ok()?;
    (!relative.as_os_str().is_empty()).then(|| slashed(relative))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place() -> Place<'static> {
        Place {
            root: Path::new("/checkout"),
            cwd: Path::new("/checkout/workspace"),
        }
    }

    fn selected() -> BTreeSet<String> {
        BTreeSet::from(["path+file:///repo#example@0.1.0".to_owned()])
    }

    #[test]
    fn cargo_artifacts_supply_unique_local_coverage_even_when_fresh() {
        let output = concat!(
            r#"{"reason":"compiler-artifact","package_id":"path+file:///repo#example@0.1.0","target":{"kind":["lib"],"src_path":"/checkout/workspace/src/lib.rs"},"fresh":true}"#,
            "\n",
            r#"{"reason":"compiler-artifact","package_id":"path+file:///repo#example@0.1.0","target":{"kind":["lib"],"src_path":"/checkout/workspace/src/lib.rs"},"fresh":false}"#,
            "\n",
            r#"{"reason":"compiler-artifact","package_id":"path+file:///repo#example@0.1.0","target":{"kind":["lib"],"src_path":"/registry/dep/src/lib.rs"}}"#,
            "\n",
            r#"{"reason":"compiler-artifact","package_id":"local-dependency","target":{"kind":["lib"],"src_path":"/checkout/shared/src/lib.rs"}}"#,
            "\n",
            r#"{"reason":"build-script-executed","out_dir":"/checkout/workspace/target"}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
        );
        let report = read(output, place(), &selected()).expect("Cargo report");
        assert!(report.success);
        assert_eq!(report.files, ["workspace/src/lib.rs"]);
        assert_eq!(report.packages, selected());
        assert!(report.findings.is_empty());
    }

    #[test]
    fn failed_cargo_run_preserves_located_and_project_wide_diagnostics() {
        let output = r#"{"reason":"compiler-message","message":{"level":"warning","code":{"code":"clippy::clone_on_copy"},"message":"using clone on a Copy value","spans":[{"file_name":"src/other.rs","line_start":1,"column_start":1,"is_primary":false},{"file_name":"src/lib.rs","line_start":3,"column_start":5,"is_primary":true}]}}
{"reason":"compiler-message","message":{"level":"error","code":null,"message":"could not find a native library","spans":[{"file_name":"<unknown>","line_start":1,"column_start":1,"is_primary":true}]}}
{"reason":"compiler-message","message":{"level":"failure-note","code":null,"message":"For more information, try rustc --explain","spans":[]}}
{"reason":"build-finished","success":false}"#;
        let report = read(output, place(), &selected()).expect("Cargo report");
        assert!(!report.success);
        assert!(report.files.is_empty());
        let [warning, error] = report.findings.as_slice() else {
            panic!("expected the warning and error");
        };
        assert_eq!(warning.level, Level::Warning);
        assert_eq!(warning.rule.as_deref(), Some("clippy::clone_on_copy"));
        assert_eq!(warning.message, "using clone on a Copy value");
        assert_eq!(warning.place(), "workspace/src/lib.rs:3:5");
        assert_eq!(error.level, Level::Error);
        assert_eq!(error.file, None);
        assert_eq!(error.message, "could not find a native library");
    }

    #[test]
    fn malformed_or_incomplete_cargo_output_has_no_verdict() {
        let finished = r#"{"reason":"build-finished","success":true}"#;
        for output in [
            String::new(),
            format!("{finished}\n{finished}"),
            format!("not JSON\n{finished}"),
            format!("{{\"reason\":\"unknown\"}}\n{finished}"),
            format!(
                "{{\"reason\":\"compiler-artifact\",\"target\":{{\"src_path\":\"src/lib.rs\"}}}}\n{finished}"
            ),
        ] {
            assert!(
                read(&output, place(), &selected()).is_err(),
                "accepted {output:?}"
            );
        }
    }
}
