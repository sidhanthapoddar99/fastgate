//! Whether a trace proves that its command's own program never started.
//!
//! The guard can tell a program that could not be executed from one that ran and failed only
//! when it execs the program itself. Under the tracer, the guard execs strace, and strace then
//! looks the program up and execs it. A missing program makes strace stop before any traced
//! process exists, and a failed exec leaves the root's only execve failed. Either way the check
//! never ran, so the run must say so instead of reporting a failed check.

#[derive(Default)]
pub(super) struct Start {
    lines: usize,
    ran: bool,
    read_to_end: bool,
}

impl Start {
    pub(super) fn line(&mut self) {
        self.lines += 1;
    }

    /// One complete call of the root process.
    pub(super) fn root_call(&mut self, name: &str, result: &str) {
        if matches!(name, "execve" | "execveat") && result == "0" {
            self.ran = true;
        }
    }

    pub(super) fn read_to_end(&mut self) {
        self.read_to_end = true;
    }

    /// True only when the whole stream was read and it holds no line at all, or its root's every
    /// exec failed and the root then exited. Anything else, an unreadable stream included, proves
    /// nothing, and the caller keeps the exit it saw.
    pub(super) fn never_executed(&self, root: Option<u32>, root_exited: bool) -> bool {
        self.read_to_end && !self.ran && (self.lines == 0 || root.is_some() && root_exited)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::path::Path;

    fn never(trace: &str) -> bool {
        super::super::read(Cursor::new(trace), Path::new("/p"), None).never_executed()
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
}
