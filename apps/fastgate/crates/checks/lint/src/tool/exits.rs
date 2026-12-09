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

/// What `code` means for `tool` in `mode`. 0 is always clean; each tool's module reads the rest
/// of its codes, and a tool a language crate owns reads them from that language.
pub fn meaning(tool: Tool, mode: Mode, code: i32) -> Exit {
    if code != 0
        && let Some(language) = crate::language::of(tool)
    {
        return language.exit(tool, mode, code);
    }
    if code == 0 {
        return Exit::Clean;
    }
    crate::tools::exit(tool, mode, code)
}
