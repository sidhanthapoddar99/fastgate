//! Reads each tool's report into [`Finding`]s, from its JSON where it has one and from its text
//! where it has none, and checks the report against the tool's exit code. A report that does not
//! explain the exit code, such as a failure with no finding, is unreadable: the unit did not run.

mod mypy;
mod oxfmt;
mod oxlint;
mod ruff;
mod tsc;

use crate::finding::{Finding, Level, Place};
use crate::tool::{Mode, Tool};

/// What one run of a tool left.
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// The exit code, or `None` when a signal ended it.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// The findings in a tool's report, or why the report cannot be trusted.
pub fn read(
    tool: Tool,
    mode: Mode,
    out: &Output,
    place: Place<'_>,
) -> Result<Vec<Finding>, String> {
    let code = out
        .code
        .ok_or_else(|| "the tool was ended by a signal".to_owned())?;
    let findings = match tool {
        Tool::Ruff => ruff::read(&out.stdout, place),
        Tool::Mypy => mypy::read(&out.stdout, place),
        Tool::Oxlint => oxlint::read(&out.stdout, place),
        Tool::Oxfmt => return oxfmt::read(mode, code, out, place),
        Tool::Tsc => tsc::read(&out.stdout, place),
    }
    .map_err(|e| format!("its report could not be read ({e}), exit code {code}"))?;
    agrees(tool, code, &findings)?;
    Ok(findings)
}

/// Checks that the exit code says what the findings say: 0 with no error, or the tool's failure
/// code with at least one. Anything else, such as a config error or a crash, is not a result.
fn agrees(tool: Tool, code: i32, findings: &[Finding]) -> Result<(), String> {
    let errors = findings.iter().filter(|f| f.level == Level::Error).count();
    let failure_codes: &[i32] = match tool {
        Tool::Tsc => &[1, 2],
        _ => &[1],
    };
    match (code, errors) {
        (0, 0) => Ok(()),
        (0, n) => Err(format!("it exited 0 but reported {n} error(s)")),
        (c, n) if failure_codes.contains(&c) && n > 0 => Ok(()),
        (c, 0) => Err(format!("it exited {c} without reporting an error")),
        (c, _) => Err(format!("it exited {c}, which it uses for no finding")),
    }
}

/// The start of a tool's output, for a message about output that could not be read.
pub fn excerpt(text: &str) -> String {
    const MAX: usize = 600;
    let text = text.trim();
    match text.char_indices().nth(MAX) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_code_must_agree_with_the_findings() {
        let error = Finding::new(Level::Error, "e");
        let warning = Finding::new(Level::Warning, "w");
        assert!(agrees(Tool::Ruff, 0, &[]).is_ok());
        assert!(agrees(Tool::Oxlint, 0, std::slice::from_ref(&warning)).is_ok());
        assert!(agrees(Tool::Ruff, 1, std::slice::from_ref(&error)).is_ok());
        assert!(agrees(Tool::Tsc, 2, std::slice::from_ref(&error)).is_ok());
        assert!(agrees(Tool::Ruff, 0, std::slice::from_ref(&error)).is_err());
        assert!(
            agrees(Tool::Ruff, 1, &[warning]).is_err(),
            "a failure needs an error"
        );
        assert!(
            agrees(Tool::Ruff, 2, &[error]).is_err(),
            "2 is a config error"
        );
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
        assert_eq!(excerpt(&"x".repeat(700)).chars().count(), 601);
    }
}
