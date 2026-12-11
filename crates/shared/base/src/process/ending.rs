//! How a process ended by a signal, and ending this process the same way, named the same on every
//! platform.
//!
//! Only Unix ends a process by a signal. On Windows every end is an exit code, so no status there
//! names a signal.

use std::process::ExitStatus;

/// The signal that ended the process of `status`, or `None` when it exited with a code.
pub fn exit_signal(status: &ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    return std::os::unix::process::ExitStatusExt::signal(status);
    #[cfg(windows)]
    {
        let _ = status;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exit_with_a_code_names_no_signal() {
        assert_eq!(exit_signal(&ExitStatus::default()), None);
    }
}
