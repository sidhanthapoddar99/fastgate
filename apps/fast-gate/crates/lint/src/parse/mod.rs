//! Reads each tool's report into [`Finding`]s, from its JSON where it has one and from its text
//! where it has none, and checks the report against the tool's exit code. A report is accepted only
//! whole: every line is read, and the exit code says what the findings say, as the tool's exit table
//! in [`crate::tool::meaning`] has it. Anything else, a failure with no finding, a clean exit with
//! an error, an unknown code or a line the reader does not know, is unreadable: the unit did not
//! run.

mod mypy;
mod oxfmt;
mod oxlint;
mod ruff;
mod tsc;

use crate::finding::{Finding, Level, Place};
use crate::tool::{Exit, Mode, Tool, meaning};

/// What one run of a tool left.
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// The exit code, or `None` when a signal ended it.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// A report read whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// The files the tool says it checked, when its report counts them.
    pub checked: Option<usize>,
}

/// How warnings count, from the project's own arguments: oxlint's `--deny-warnings` and
/// `--max-warnings=N` make warnings past the limit fail the run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Warnings {
    pub limit: Option<usize>,
}

impl Warnings {
    pub fn of(tool: Tool, args: &[String]) -> Self {
        if tool != Tool::Oxlint {
            return Self::default();
        }
        let mut limit = None;
        let mut words = args.iter();
        while let Some(a) = words.next() {
            if a == "--deny-warnings" {
                limit = Some(0);
            } else if let Some(n) = a.strip_prefix("--max-warnings=") {
                limit = n.parse().ok();
            } else if a == "--max-warnings" {
                limit = words.next().and_then(|n| n.parse().ok());
            }
        }
        Self { limit }
    }

    /// A run-wide error when `findings` hold more warnings than the limit allows, as the tool
    /// counts them over the whole run.
    pub fn over(self, findings: &[Finding]) -> Option<Finding> {
        let limit = self.limit?;
        let warned = findings
            .iter()
            .filter(|f| f.level == Level::Warning)
            .count();
        (warned > limit).then(|| Finding {
            rule: Some("max-warnings".to_owned()),
            ..Finding::new(
                Level::Error,
                format!("{warned} warning(s), over the limit of {limit} the unit's arguments set"),
            )
        })
    }
}

/// The report in a tool's output, or why it cannot be trusted.
pub fn read(tool: Tool, mode: Mode, out: &Output, place: Place<'_>) -> Result<Report, String> {
    read_with(tool, mode, out, place, Warnings::default())
}

/// As [`read`], with the project's warning limit.
pub fn read_with(
    tool: Tool,
    mode: Mode,
    out: &Output,
    place: Place<'_>,
    warnings: Warnings,
) -> Result<Report, String> {
    let code = out
        .code
        .ok_or_else(|| "the tool was ended by a signal".to_owned())?;
    let report = match tool {
        Tool::Ruff => ruff::read(&out.stdout, place).map(Report::of),
        Tool::Mypy => mypy::read(&out.stdout, place).map(Report::of),
        Tool::Oxlint => oxlint::read(&out.stdout, place),
        Tool::Oxfmt => return oxfmt::read(mode, code, out, place),
        Tool::Tsc => tsc::read(&out.stdout, place).map(Report::of),
    }
    .map_err(|e| format!("its report could not be read ({e}), exit code {code}"))?;
    agrees(meaning(tool, mode, code), code, &report.findings, warnings)?;
    Ok(report)
}

impl Report {
    fn of(findings: Vec<Finding>) -> Self {
        Self {
            findings,
            checked: None,
        }
    }
}

/// Checks that the exit code says what the findings say: clean with no error, or findings with at
/// least one error, or with warnings when a warning limit can make warnings fail.
fn agrees(exit: Exit, code: i32, findings: &[Finding], warnings: Warnings) -> Result<(), String> {
    let count = |l: Level| findings.iter().filter(|f| f.level == l).count();
    let (errors, warned) = (count(Level::Error), count(Level::Warning));
    match exit {
        Exit::Clean if errors == 0 => Ok(()),
        Exit::Clean => Err(format!("it exited {code} but reported {errors} error(s)")),
        Exit::Findings if errors > 0 || (warnings.limit.is_some() && warned > 0) => Ok(()),
        Exit::Findings => Err(format!("it exited {code} without reporting an error")),
        Exit::Other => Err(format!("it exited {code}, which it uses for no finding")),
    }
}

/// The start of a text, at most a few hundred characters, for a message about output that could
/// not be read, so a report never carries a tool's whole output.
pub fn excerpt(text: &str) -> String {
    const MAX: usize = 200;
    let text = text.trim();
    match text.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agrees_for(tool: Tool, code: i32, found: &[Finding]) -> Result<(), String> {
        agrees(
            meaning(tool, Mode::Check, code),
            code,
            found,
            Warnings::default(),
        )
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
        assert!(agrees(Exit::Findings, 1, &[warning], w).is_ok());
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

    #[test]
    fn an_excerpt_is_short() {
        assert_eq!(excerpt("  hi \n"), "hi");
        assert_eq!(excerpt(&"x".repeat(700)).chars().count(), 201);
    }
}
