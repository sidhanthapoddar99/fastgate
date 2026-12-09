//! The existing opt-in system-manager I/O accounting installer.

use std::io;
use std::process::{Command, ExitStatus};

#[doc(hidden)]
pub const INSTALLER: &str = include_str!("io_install.py");

pub fn install(path: &str, content: &str) -> io::Result<ExitStatus> {
    fastgate_base::launch::status(Command::new("/usr/bin/sudo").args([
        "--",
        "/usr/bin/python3",
        "-I",
        "-S",
        "-c",
        INSTALLER,
        path,
        content,
    ]))
}
