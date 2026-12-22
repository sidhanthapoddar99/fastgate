//! The words a home's faults say, shared with the run that reports them.

use fastgate_diag::{Diagnostic, codes::run as code};
use std::fmt::Display;
use std::io;

pub const SLICE_NOT_RETIRED: &str = "the target's systemd invocation could not be retired";
pub const TREE_OUTLIVED_KILL: &str = "the process tree outlived the kill grace";
pub const BAD_ISOLATED_NAME: &str = "the isolated command environment has an invalid variable name";
pub const NATIVE_NEEDS_ALLOCATION: &str = "native cases require an enclosing scoped allocation";

/// The command for a program that is not on this machine.
pub const INSTALL: &str = "mise install";

pub fn not_started(program: &str, why: impl Display) -> String {
    format!("`{program}` could not be started: {why}")
}

/// The fault of a program that did not start. Only one that is not there can be installed.
pub(crate) fn start_fault(program: &str, e: &io::Error) -> Box<Diagnostic> {
    let fault = Diagnostic::error(&code::CANNOT_START, not_started(program, e));
    match e.kind() {
        io::ErrorKind::NotFound => fault.next(INSTALL).boxed(),
        _ => fault.boxed(),
    }
}

/// The fault of a command that systemd gave no slice or scope, so it never ran.
#[cfg(target_os = "linux")]
pub(crate) fn not_placed(why: impl Display) -> Box<Diagnostic> {
    let why = format!("the command was not started: {why}");
    Diagnostic::error(&code::CANNOT_START, why).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_program_that_is_not_there_is_to_be_installed() {
        let gone = start_fault("tool", &io::ErrorKind::NotFound.into());
        assert_eq!(gone.next.as_deref(), Some(INSTALL));
        let slow = start_fault("tool", &io::Error::other("deadline elapsed"));
        assert_ne!(slow.next.as_deref(), Some(INSTALL), "{slow:?}");
    }
}
