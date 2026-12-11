//! How a wrapper passes its child's end on, the same on every platform: the same exit code, or
//! death by the same signal where the platform ends a process by one.

use std::process::ExitStatus;

/// End this process by `sig`, with its default action, so a parent that reads the wait status sees
/// the signal. If that fails, or the platform has no signals, exit with the shell's code for it.
pub fn die_by(sig: i32) -> ! {
    #[cfg(unix)]
    let _ = signal_hook::low_level::emulate_default_handler(sig);
    std::process::exit(128 + sig)
}

/// How a wrapper passes a child's end on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassOn {
    /// The same exit code.
    Code(u8),
    /// Death by the same signal.
    Signal(i32),
}

pub fn pass_on(status: &ExitStatus) -> PassOn {
    match (
        status.code(),
        fastgate_base::process::ending::exit_signal(status),
    ) {
        (Some(c), _) => PassOn::Code(u8::try_from(c).unwrap_or(1)),
        (None, Some(s)) => PassOn::Signal(s),
        (None, None) => PassOn::Code(255),
    }
}

/// The status as a shell reports it: the exit code, or 128 plus the signal that ended the child.
pub fn shell_code(status: &ExitStatus) -> u8 {
    match pass_on(status) {
        PassOn::Code(c) => c,
        PassOn::Signal(s) => u8::try_from(128 + s).unwrap_or(255),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exit_code_passes_on_as_itself() {
        assert_eq!(pass_on(&ExitStatus::default()), PassOn::Code(0));
        assert_eq!(shell_code(&ExitStatus::default()), 0);
    }
}
