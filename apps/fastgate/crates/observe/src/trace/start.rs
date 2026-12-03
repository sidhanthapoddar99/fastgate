//! Whether a trace proves that its command's own program never started.
//!
//! The guard can tell a program that could not be executed from one that ran and failed only
//! when it execs the program itself. Under the tracer, the guard execs strace, and strace then
//! looks the program up and execs it. A missing program makes strace stop before any traced
//! process exists, and a failed exec leaves the root's only execve failed. Either way the check
//! never ran, so the run must say so instead of reporting a failed check.

#[derive(Default)]
pub(super) enum Start {
    #[default]
    Unseen,
    Failed,
    Unproven,
}

impl Start {
    /// One complete call of the root process.
    pub(super) fn root_call(&mut self, name: &str, result: &str) {
        if matches!(name, "execve" | "execveat") && !matches!(self, Self::Unproven) {
            *self = if result.starts_with("-1 ") {
                Self::Failed
            } else {
                Self::Unproven
            };
        }
    }

    pub(super) fn failed(&self) -> bool {
        matches!(self, Self::Failed)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::Path;

    fn never(trace: &str) -> bool {
        super::super::read(Cursor::new(trace), Path::new("/p"), None).never_executed(Some(1))
    }

    #[test]
    fn an_empty_trace_or_a_failed_root_exec_proves_the_program_never_started() {
        assert!(never(""), "strace stopped before any traced process");
        assert!(never(
            "7 execve(\"/p/x\", [...], 0x0) = -1 EACCES (Permission denied)\n7 +++ exited with 1 +++\n"
        ));
    }

    #[test]
    fn a_started_program_or_an_unread_root_proves_nothing() {
        let ran =
            "7 execve(\"/p/x\", [...], 0x0) = 0\n7 exit_group(1) = ?\n7 +++ exited with 1 +++\n";
        assert!(!never(ran));
        let retried = "7 execve(\"/a/x\", [...], 0x0) = -1 ENOENT (No such file or directory)\n\
                       7 execve(\"/p/x\", [...], 0x0) = 0\n7 +++ exited with 0 +++\n";
        assert!(!never(retried));
        assert!(
            !never("7 read(0, \"\", 1) = 0\n"),
            "a first line that is no exec"
        );
        assert!(
            !never("7 execve(\"/p/x\", [...], 0x0) = -1 ENOENT (No such file or directory)\n"),
            "a root whose exit is missing"
        );
    }

    #[test]
    fn a_partial_or_mismatched_trace_does_not_prove_startup_failure() {
        let failed = "7 execve(\"/p/x\", [...], 0x0) = -1 ENOENT (No such file or directory)\n";
        let complete = format!("{failed}7 +++ exited with 1 +++\n");
        assert!(!never(&format!("{complete}truncated line")));
        assert!(!never(&format!("{failed}7 +++ exited with 2 +++\n")));
    }
}
