//! The exit codes every command uses. Root help, `help exit-codes` and the catalog all print this
//! one table.

use fastgate_diag::ExitClass;
use serde::Serialize;

/// The process exit code for a panic, `EX_SOFTWARE` in `sysexits.h`. Never 1, so a crash is not a
/// failing check, and never 101, so it is not a cargo failure.
pub(crate) const PANIC_EXIT: u8 = ExitClass::Crashed.code();

#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct ExitCode {
    pub code: u8,
    pub name: &'static str,
    pub meaning: &'static str,
}

pub(crate) const EXIT_CODES: &[ExitCode] = &[
    ExitCode {
        code: 0,
        name: "passed",
        meaning: "everything asked for ran and passed",
    },
    ExitCode {
        code: ExitClass::Failed.code(),
        name: "failed",
        meaning: "a check ran and failed",
    },
    ExitCode {
        code: ExitClass::Usage.code(),
        name: "usage",
        meaning: "bad usage or config: fix the command line or a config file",
    },
    ExitCode {
        code: ExitClass::CouldNotRun.code(),
        name: "could-not-run",
        meaning: "a check could not run or could not be judged, so nothing is known about it",
    },
    ExitCode {
        code: PANIC_EXIT,
        name: "crashed",
        meaning: "fastgate itself crashed; this is a bug, never a check result",
    },
    ExitCode {
        code: super::outcome::Exit::Interrupted.code(),
        name: "interrupted",
        meaning: "the run was interrupted; inspect the last result and rerun if needed",
    },
];

/// The table as help text, one code per line, indented by two spaces.
pub(crate) fn text(codes: &[(u8, &str)]) -> String {
    codes
        .iter()
        .map(|(code, meaning)| format!("  {code:<3} {meaning}\n"))
        .collect()
}

/// The shared table as `(code, meaning)` pairs.
pub(crate) fn pairs() -> Vec<(u8, &'static str)> {
    EXIT_CODES.iter().map(|e| (e.code, e.meaning)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the table lists `class`. The match has no wildcard, so a new class fails to compile
    /// until it is listed here and in the table.
    fn listed(class: ExitClass) -> bool {
        match class {
            ExitClass::Warning
            | ExitClass::Failed
            | ExitClass::Usage
            | ExitClass::CouldNotRun
            | ExitClass::Crashed => EXIT_CODES.iter().any(|e| e.code == class.code()),
        }
    }

    #[test]
    fn the_table_lists_every_exit_class_and_passed() {
        for class in [
            ExitClass::Warning,
            ExitClass::Failed,
            ExitClass::Usage,
            ExitClass::CouldNotRun,
            ExitClass::Crashed,
        ] {
            assert!(listed(class), "{class:?}");
        }
        assert_eq!(EXIT_CODES[0].code, 0);
    }
}
