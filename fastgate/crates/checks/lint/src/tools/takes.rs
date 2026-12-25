//! What each tool takes of the machine: the one list that a run's ask, the checks that run side by
//! side and the words of a tool's own thread limit are all made from.

use fastgate_workspace::check::Tool;

const GIB: u64 = 1 << 30;

/// The memory that one crate takes when it is as large as the largest seen, which took 1.9 GiB. It
/// stays free beside the compiler jobs of all checks.
pub const LARGE_CRATE_BYTES: u64 = 2 * GIB;

/// What one tool takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Takes {
    /// The most threads that it uses, `u32::MAX` for one that uses all it gets.
    pub threads: u32,
    /// The threads that are its share while others wait for some.
    pub share: u32,
    /// Its memory on any number of threads, which a run that nothing has measured asks for.
    pub bytes: u64,
    /// The memory of one compiler job, for a tool that is a build. Such a tool says how many
    /// compilers it runs, so it can fill the cores that the others leave idle.
    pub job: Option<u64>,
}

/// The entry of `tool`.
pub fn takes(tool: Tool) -> Takes {
    let checker = |threads, share| Takes {
        threads,
        share,
        bytes: 4 * GIB,
        job: None,
    };
    match tool {
        Tool::Mypy => checker(1, 1),
        // A type checker hands one program to a few checkers, which each look at much of it again.
        // Four are what tsc starts by itself.
        Tool::Tsc | Tool::BunCheck | Tool::Ty => checker(u32::MAX, 4),
        // These share out files, so each thread more makes them faster.
        Tool::Ruff | Tool::Oxlint | Tool::Oxfmt | Tool::Rustfmt => Takes {
            threads: u32::MAX,
            share: u32::MAX,
            bytes: GIB,
            job: None,
        },
        // A compiler job of a check makes no machine code but for build scripts and macros. Twelve at
        // once took 3.8 GiB in a workspace of 400 packages.
        Tool::Clippy => Takes {
            threads: u32::MAX,
            share: u32::MAX,
            bytes: 4 * GIB,
            job: Some(GIB),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_never_more_than_a_tool_uses_and_a_job_never_more_than_its_tool() {
        for tool in [
            Tool::Ruff,
            Tool::Oxlint,
            Tool::Oxfmt,
            Tool::Rustfmt,
            Tool::Clippy,
            Tool::Mypy,
            Tool::Ty,
            Tool::Tsc,
            Tool::BunCheck,
        ] {
            let takes = takes(tool);
            assert!((1..=takes.threads).contains(&takes.share), "{tool:?}");
            assert!(takes.job.is_none_or(|job| job <= takes.bytes), "{tool:?}");
        }
    }

    #[test]
    fn only_a_serial_checker_is_told_one_thread() {
        assert_eq!(takes(Tool::Mypy).threads, 1);
        for tool in [Tool::Ruff, Tool::Clippy, Tool::Tsc, Tool::Ty] {
            assert_eq!(takes(tool).threads, u32::MAX, "{tool:?}");
        }
    }
}
