//! Reads each tool's report into [`Finding`]s through the tool's own reader, and checks the report
//! against the tool's exit code. A report is accepted only
//! whole: every line is read, and the exit code says what the findings say, as the tool's exit table
//! in [`crate::tool::meaning`] has it. Anything else, a failure with no finding, a clean exit with
//! an error, an unknown code or a line the reader does not know, is unreadable: the unit did not
//! run.

use crate::tool::{Exit, meaning};
use fastgate_diag::findings::finding::{Finding, Level, Place};
use fastgate_exec::process::capture::Output;
use fastgate_workspace::check::Tool;

/// A report read whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// The files the tool says it checked, when its report counts them.
    pub checked: Option<usize>,
    pub sources: Vec<String>,
    pub dependencies: Vec<String>,
    /// The Python whose installed packages mypy looked through.
    pub programs: Vec<String>,
    /// How many modules mypy took from its own cache instead of checking them again.
    pub cached: usize,
}

/// How warnings count: past `limit`, warnings fail the run. The tool's own arguments or command
/// set the limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Warnings {
    pub limit: Option<usize>,
}

impl Warnings {
    pub fn of(tool: Tool, args: &[String]) -> Self {
        Self {
            limit: crate::tools::warning_limit(tool, args),
        }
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
                crate::tools::over_limit(tool, warned).unwrap_or_else(|| {
                    format!(
                        "{warned} warning(s), over the limit of {limit} the unit's arguments set"
                    )
                }),
            )
        })
    }
}

pub(crate) struct NativeReport {
    pub(crate) report: Report,
    tool: Tool,
    exit: Exit,
    code: i32,
}

impl NativeReport {
    pub(crate) fn finish(mut self, warnings: Warnings) -> Result<Report, String> {
        if crate::tools::reports_empty_input(self.tool) && self.report.checked == Some(0) {
            return Ok(self.report); // The tool explicitly reported an empty input.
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
    out: &Output,
    place: Place<'_>,
    supplied: &[String],
) -> Result<NativeReport, String> {
    let code = out
        .code
        .ok_or_else(|| "the tool was ended by a signal".to_owned())?;
    let exit = meaning(tool, code);
    if exit == Exit::Other {
        return Err(format!(
            "it exited {code}, which it does not use for findings"
        ));
    }
    // A reader's outer fault is its whole sentence; the inner one is told with the exit code.
    let report = match crate::tools::report(tool, exit, code, out, place) {
        Some(read) => read?,
        None => match crate::language::of(tool) {
            Some(language) => language.report(tool, out, place, supplied)?,
            None => Err(format!("{} is a tool this build cannot run", tool.name())),
        },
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
pub(crate) fn agrees(exit: Exit, code: i32, findings: &[Finding]) -> Result<(), String> {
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

/// The particular text record the reader rejected. Never echo the rest of the stream.
pub(crate) fn bad_line(why: &str, line: &str) -> String {
    format!("{why}: {}", crate::run::invoke::excerpt(line))
}

/// Where a JSON report stopped being valid.
pub fn json_error(error: serde_json::Error) -> String {
    format!(
        "invalid JSON at line {}, column {}",
        error.line(),
        error.column()
    )
}

/// A new field at any depth is harmless. Losing a required one still invalidates the report.
#[cfg(test)]
pub(crate) fn check_fields<T: PartialEq + std::fmt::Debug>(
    text: &str,
    required: &str,
    read: impl Fn(&str) -> Result<T, String>,
) -> T {
    let expected = read(text).expect("read");
    let extended = text.replace('{', r#"{"extra":true,"#);
    assert_eq!(read(&extended).expect("extra fields"), expected);
    let missing = text.replace(&format!("\"{required}\""), "\"other\"");
    assert!(read(&missing).is_err());
    expected
}
