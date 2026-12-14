//! How a process ended: by a signal, and whether the process itself caused it, named the same on
//! every platform.
//!
//! Only Unix ends a process by a signal. On Windows every end is an exit code, so no status there
//! names a signal, and a crash has an exit code of its own.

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

/// The signals that a process gets for what it did itself: an abort, a wild pointer, a bad
/// instruction. Any other can come from outside, such as the kill of a machine out of memory.
#[cfg(unix)]
const OWN_SIGNALS: [nix::sys::signal::Signal; 7] = {
    use nix::sys::signal::Signal::{SIGABRT, SIGBUS, SIGFPE, SIGILL, SIGSEGV, SIGSYS, SIGTRAP};
    [SIGABRT, SIGBUS, SIGFPE, SIGILL, SIGSEGV, SIGSYS, SIGTRAP]
};

/// The exit codes that Windows gives a process that crashed, with what each one means.
const CRASH_CODES: [(u32, &str); 8] = [
    (0x8000_0003, "a breakpoint"),
    (0xC000_0005, "an access violation"),
    (0xC000_001D, "an illegal instruction"),
    (0xC000_0094, "a division by zero"),
    (0xC000_00FD, "a stack overflow"),
    (0xC000_0374, "a corrupted heap"),
    (0xC000_0409, "an abort"),
    (0xC000_0420, "a failed assertion"),
];

/// The name of `signal`, such as `SIGSEGV`.
pub fn signal_name(signal: i32) -> String {
    #[cfg(unix)]
    if let Ok(known) = nix::sys::signal::Signal::try_from(signal) {
        return known.as_str().to_owned();
    }
    format!("signal {signal}")
}

/// What ended a process that crashed by itself, such as `SIGSEGV` or `an access violation
/// (0xC0000005)`. `None` when it ended in another way, and when something outside it may have
/// ended it.
pub fn crash(exit: Option<i32>, signal: Option<i32>) -> Option<String> {
    #[cfg(unix)]
    if let Some(signal) = signal {
        let own = OWN_SIGNALS.iter().any(|own| *own as i32 == signal);
        return own.then(|| signal_name(signal));
    }
    #[cfg(windows)]
    let _ = signal;
    // Windows gives these 32 bits without a sign. No exit code of Unix is that large.
    let code = exit?.cast_unsigned();
    let (_, what) = CRASH_CODES.iter().find(|(known, _)| *known == code)?;
    Some(format!("{what} ({code:#010X})").replace("0X", "0x"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_a_signal_that_a_process_causes_itself_is_its_crash() {
        assert_eq!(crash(None, Some(6)).as_deref(), Some("SIGABRT"));
        assert_eq!(crash(None, Some(11)).as_deref(), Some("SIGSEGV"));
        for outside in [1, 2, 9, 15] {
            assert_eq!(crash(None, Some(outside)), None);
        }
        assert_eq!(signal_name(9), "SIGKILL");
        assert_eq!(signal_name(1000), "signal 1000");
    }

    #[test]
    fn a_crash_on_windows_is_known_by_its_exit_code() {
        let code = 0xC000_0005_u32.cast_signed();
        let named = crash(Some(code), None);
        assert_eq!(named.as_deref(), Some("an access violation (0xC0000005)"));
        for code in [0, 1, 101, 134] {
            assert_eq!(crash(Some(code), None), None);
        }
    }

    #[test]
    fn an_exit_with_a_code_names_no_signal() {
        assert_eq!(exit_signal(&ExitStatus::default()), None);
    }
}
