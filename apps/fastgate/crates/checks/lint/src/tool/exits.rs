//! What each tool's exit codes mean, as its own documentation and source say, in one table. A code
//! outside the table is a crash, a config error or a usage error: the unit has not run.

use fastgate_workspace::check::{Mode, Tool};

/// What one exit code says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The check found nothing that fails it.
    Clean,
    /// The check found problems, and its report says which.
    Findings,
    /// Anything else: nothing is known.
    Other,
}

/// What `code` means for `tool` in `mode`.
///
/// - Ruff: 0 no violation, 1 violations, 2 abnormal end (a bad config or argument).
/// - mypy: 0 clean, 1 errors, 2 a blocking error such as a syntax error, still reported.
/// - oxlint: 0 no error, 1 errors, or warnings past `--max-warnings` or `--deny-warnings`.
/// - oxfmt: 0 formatted, 1 a file would change, 2 a file it cannot parse, reported; its other exit
///   2, every file excluded, the report reader tells apart.
/// - tsc: 0 clean, 1 errors and no output, 2 errors and output written.
pub const fn meaning(tool: Tool, mode: Mode, code: i32) -> Exit {
    match (tool, mode, code) {
        (_, _, 0) => Exit::Clean,
        (Tool::Ruff | Tool::Oxlint | Tool::Ty, Mode::Check, 1) => Exit::Findings,
        (Tool::Mypy | Tool::Tsc, Mode::Check, 1 | 2) => Exit::Findings,
        (Tool::Oxfmt, Mode::Check, 1 | 2) => Exit::Findings,
        (Tool::Rustfmt, Mode::Check, 1) | (Tool::Clippy, Mode::Check, 101) => Exit::Findings,
        // Fixing reports what is left, and exits 1 when something is.
        (Tool::Ruff | Tool::Oxlint, Mode::Fix | Mode::FixUnsafe, 1) => Exit::Findings,
        (Tool::Oxfmt, Mode::Fix | Mode::FixUnsafe, 2) => Exit::Findings,
        _ => Exit::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tool_reads_its_own_codes() {
        assert_eq!(
            meaning(Tool::Ruff, Mode::Check, 2),
            Exit::Other,
            "a config error"
        );
        assert_eq!(
            meaning(Tool::Mypy, Mode::Check, 2),
            Exit::Findings,
            "a syntax error"
        );
        assert_eq!(meaning(Tool::Tsc, Mode::Check, 2), Exit::Findings);
        assert_eq!(
            meaning(Tool::Tsc, Mode::Check, 3),
            Exit::Other,
            "an invalid project"
        );
        assert_eq!(meaning(Tool::Oxlint, Mode::Check, 2), Exit::Other);
        for t in Tool::ALL {
            assert_eq!(meaning(t, Mode::Check, 0), Exit::Clean);
            if t != Tool::Clippy {
                assert_eq!(meaning(t, Mode::Check, 101), Exit::Other, "{t:?}");
            }
        }
    }
}
