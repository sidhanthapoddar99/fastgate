//! The exit codes every command uses. Root help, `help exit-codes` and the catalog all print this
//! one table.

use serde::Serialize;

/// The process exit code for a panic, `EX_SOFTWARE` in `sysexits.h`. Never 1, so a crash is not a
/// failing check, and never 101, so it is not a cargo failure.
pub const PANIC_EXIT: u8 = 70;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct ExitCode {
    pub code: u8,
    pub name: &'static str,
    pub meaning: &'static str,
}

pub const EXIT_CODES: &[ExitCode] = &[
    ExitCode {
        code: 0,
        name: "passed",
        meaning: "everything asked for ran and passed",
    },
    ExitCode {
        code: 1,
        name: "failed",
        meaning: "a check ran and failed",
    },
    ExitCode {
        code: 2,
        name: "usage",
        meaning: "bad usage or config: fix the command line or a config file",
    },
    ExitCode {
        code: 3,
        name: "could-not-run",
        meaning: "a check could not run or could not be judged, so nothing is known about it",
    },
    ExitCode {
        code: PANIC_EXIT,
        name: "crashed",
        meaning: "fast-gate itself crashed; this is a bug, never a check result",
    },
];

/// The table as help text, one code per line, indented by two spaces.
pub fn text(codes: &[(u8, &str)]) -> String {
    codes
        .iter()
        .map(|(code, meaning)| format!("  {code:<3} {meaning}\n"))
        .collect()
}

/// The shared table as `(code, meaning)` pairs.
pub fn pairs() -> Vec<(u8, &'static str)> {
    EXIT_CODES.iter().map(|e| (e.code, e.meaning)).collect()
}
