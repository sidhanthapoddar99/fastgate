//! Reads each tool's report into [`Finding`]s, from its JSON where it has one and from its text
//! where it has none, and checks the report against the tool's exit code. A report is accepted only
//! whole: every line is read, and the exit code says what the findings say, as the tool's exit table
//! in [`crate::tool::meaning`] has it. Anything else, a failure with no finding, a clean exit with
//! an error, an unknown code or a line the reader does not know, is unreadable: the unit did not
//! run.

mod mypy;
mod mypy_sources;

/// Read the structured diagnostics from a mypy daemon comparison.
pub fn mypy_findings(
    stdout: &str,
    place: crate::finding::Place<'_>,
) -> Result<Vec<crate::Finding>, String> {
    mypy::read(stdout, place)
}
mod oxfmt;
mod oxlint;
mod ruff;
mod ruff_progress;
mod rust {
    pub(super) mod clippy;
    pub(super) mod rustfmt;
}
mod tsc;
mod ty;

use crate::finding::{Finding, Level, Place};
use crate::tool::{Exit, Mode, Tool, meaning};

pub use fastgate_process::process::capture::Output;
pub(crate) use rust::clippy::Artifact as ClippyArtifact;
pub use rust::clippy::inventory::{
    CargoArtifact, CargoBuildScript, CargoDebuginfo, CargoInventory, CargoProfile, CargoTarget,
};

pub(crate) fn clippy_report(
    stdout: &str,
    place: Place<'_>,
    selected: &std::collections::BTreeSet<String>,
) -> Result<rust::clippy::Clippy, String> {
    rust::clippy::read(stdout, place, selected)
}

/// A report read whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// The files the tool says it checked, when its report counts them.
    pub checked: Option<usize>,
    pub sources: Vec<String>,
    pub dependencies: Vec<String>,
}

/// How warnings count, from the project's own arguments: oxlint's `--deny-warnings` and
/// `--max-warnings=N` make warnings past the limit fail the run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Warnings {
    pub limit: Option<usize>,
}

impl Warnings {
    pub fn of(tool: Tool, args: &[String]) -> Self {
        if tool == Tool::Ty {
            return Self { limit: Some(0) }; // The command always uses --error-on-warning.
        }
        if tool != Tool::Oxlint {
            return Self::default();
        }
        let mut limit = None;
        let mut deny = false;
        let mut words = args.iter();
        while let Some(a) = words.next() {
            if a == "--deny-warnings" {
                deny = true;
            } else if let Some(n) = a.strip_prefix("--max-warnings=") {
                limit = n.parse().ok();
            } else if a == "--max-warnings" {
                limit = words.next().and_then(|n| n.parse().ok());
            }
        }
        Self {
            limit: if deny { Some(0) } else { limit },
        }
    }

    /// Oxlint prints the effective root policy after config inheritance and CLI overrides.
    pub(crate) fn printed_oxlint(stdout: &str) -> Result<Self, String> {
        use serde::Deserialize;

        #[derive(Deserialize)]
        struct Config {
            #[serde(rename = "rules")]
            _rules: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
            #[serde(default)]
            options: Options,
        }

        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Options {
            deny_warnings: bool,
            max_warnings: Option<usize>,
        }

        let options = serde_json::from_str::<Config>(stdout)
            .map_err(json_error)?
            .options;
        Ok(Self {
            limit: if options.deny_warnings {
                Some(0)
            } else {
                options.max_warnings
            },
        })
    }

    /// A run-wide error when `findings` hold more warnings than the limit allows, as the tool
    /// counts them over the whole run.
    pub fn over(self, tool: Tool, findings: &[Finding]) -> Option<Finding> {
        let limit = self.limit?;
        let warned = findings
            .iter()
            .filter(|f| f.level == Level::Warning)
            .count();
        (warned > limit).then(|| Finding {
            rule: Some("max-warnings".to_owned()),
            ..Finding::new(
                Level::Error,
                if tool == Tool::Ty {
                    format!("{warned} ty warning(s) fail this check")
                } else {
                    format!(
                        "{warned} warning(s), over the limit of {limit} the unit's arguments set"
                    )
                },
            )
        })
    }
}

/// The report in a tool's output, or why it cannot be trusted.
pub fn read(tool: Tool, mode: Mode, out: &Output, place: Place<'_>) -> Result<Report, String> {
    read_with(tool, mode, out, place, Warnings::of(tool, &[]))
}

/// As [`read`], with the project's warning limit.
pub fn read_with(
    tool: Tool,
    mode: Mode,
    out: &Output,
    place: Place<'_>,
    warnings: Warnings,
) -> Result<Report, String> {
    read_native(tool, mode, out, place)?.finish(warnings)
}

pub(crate) struct NativeReport {
    pub(crate) report: Report,
    tool: Tool,
    exit: Exit,
    code: i32,
}

impl NativeReport {
    pub(crate) fn finish(mut self, warnings: Warnings) -> Result<Report, String> {
        if self.tool == Tool::Oxfmt && self.report.checked == Some(0) {
            return Ok(self.report); // The formatter explicitly reported an empty input.
        }
        self.report
            .findings
            .extend(warnings.over(self.tool, &self.report.findings));
        agrees(self.exit, self.code, &self.report.findings)?;
        Ok(self.report)
    }
}

pub(crate) fn read_native(
    tool: Tool,
    mode: Mode,
    out: &Output,
    place: Place<'_>,
) -> Result<NativeReport, String> {
    let code = out
        .code
        .ok_or_else(|| "the tool was ended by a signal".to_owned())?;
    let exit = meaning(tool, mode, code);
    if exit == Exit::Other {
        return Err(format!(
            "it exited {code}, which it does not use for findings"
        ));
    }
    if !matches!(tool, Tool::Oxfmt | Tool::Mypy | Tool::Ruff | Tool::Ty) && !out.stderr.is_empty() {
        return Err(format!(
            "it wrote unexpected output on stderr and exited {code}"
        ));
    }
    let report = match tool {
        Tool::Ruff => Ok(Report {
            findings: ruff::read(&out.stdout, place)?,
            sources: ruff_progress::read(&out.stderr)?,
            ..Report::default()
        }),
        Tool::Mypy => {
            let findings = mypy::read(&out.stdout, place)?;
            let inventory = mypy_sources::read(&out.stderr, findings.len(), code, place)?;
            Ok(Report {
                findings,
                sources: inventory.sources,
                dependencies: inventory.imports,
                ..Report::default()
            })
        }
        Tool::Ty => ty::read(out, place),
        Tool::Oxlint => oxlint::read(&out.stdout, place),
        Tool::Oxfmt => oxfmt::read(mode, exit, code, out, place),
        Tool::Tsc => tsc::read(&out.stdout, place),
        Tool::Clippy => Err("Cargo evidence requires its workspace inventory".into()),
        Tool::Rustfmt => Ok(Report {
            findings: rust::rustfmt::read(&out.stdout, place)?,
            ..Report::default()
        }),
    }
    .map_err(|e| format!("its report could not be read ({e}), exit code {code}"))?;
    Ok(NativeReport {
        report,
        tool,
        exit,
        code,
    })
}

/// A findings exit needs an error, including a warning-budget error derived from the report.
fn agrees(exit: Exit, code: i32, findings: &[Finding]) -> Result<(), String> {
    let errors = findings.iter().filter(|f| f.level == Level::Error).count();
    match exit {
        Exit::Clean if errors == 0 => Ok(()),
        Exit::Clean => Err(format!("it exited {code} but reported {errors} error(s)")),
        Exit::Findings if errors > 0 => Ok(()),
        Exit::Findings => Err(format!("it exited {code} without reporting an error")),
        Exit::Other => Err(format!(
            "it exited {code}, which it does not use for findings"
        )),
    }
}

fn json_error(error: serde_json::Error) -> String {
    format!(
        "invalid JSON at line {}, column {}",
        error.line(),
        error.column()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agrees_for(tool: Tool, code: i32, found: &[Finding]) -> Result<(), String> {
        agrees(meaning(tool, Mode::Check, code), code, found)
    }

    #[test]
    fn the_exit_code_must_agree_with_the_findings() {
        let error = Finding::new(Level::Error, "e");
        let warning = Finding::new(Level::Warning, "w");
        assert!(agrees_for(Tool::Ruff, 0, &[]).is_ok());
        assert!(agrees_for(Tool::Oxlint, 0, std::slice::from_ref(&warning)).is_ok());
        assert!(agrees_for(Tool::Ruff, 1, std::slice::from_ref(&error)).is_ok());
        assert!(agrees_for(Tool::Mypy, 2, std::slice::from_ref(&error)).is_ok());
        assert!(agrees_for(Tool::Ruff, 0, std::slice::from_ref(&error)).is_err());
        assert!(agrees_for(Tool::Ruff, 1, std::slice::from_ref(&warning)).is_err());
        assert!(
            agrees_for(Tool::Ruff, 2, &[error]).is_err(),
            "2 is a config error"
        );
    }

    #[test]
    fn a_warning_limit_lets_warnings_fail_a_run() {
        let w = Warnings::of(Tool::Oxlint, &["--max-warnings=1".to_owned()]);
        assert_eq!(w.limit, Some(1));
        let warning = Finding::new(Level::Warning, "w");
        assert!(
            w.over(Tool::Oxlint, std::slice::from_ref(&warning))
                .is_none()
        );
        assert!(w.over(Tool::Oxlint, &[warning.clone(), warning]).is_some());
        let deny = ["--deny-warnings".to_owned()];
        assert_eq!(Warnings::of(Tool::Oxlint, &deny).limit, Some(0));
        assert_eq!(Warnings::of(Tool::Ruff, &deny).limit, None);
    }

    #[test]
    fn a_signal_is_never_a_result() {
        let out = Output {
            code: None,
            ..Output::default()
        };
        let place = Place {
            root: std::path::Path::new("/p"),
            cwd: std::path::Path::new("/p"),
        };
        assert!(read(Tool::Ruff, Mode::Check, &out, place).is_err());
    }
}
