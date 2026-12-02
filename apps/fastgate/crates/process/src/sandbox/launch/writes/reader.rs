//! Enter the same checked mount tree as a prepare, with only the assigned published output.

use super::{Root, mounts, payload, take_text, verify_launcher_io};
use std::{ffi::OsString, io, process::ExitCode};

pub(super) fn launch(args: &mut impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let cutoff = serde_json::from_str(&take_text(args)?)?;
    let receipt = serde_json::from_str(&take_text(args)?)?;
    let binding = serde_json::from_str(&take_text(args)?)?;
    let temporary = serde_json::from_str(&take_text(args)?)?;
    let roots: Vec<Root> = serde_json::from_str(&take_text(args)?)?;
    let keys: Vec<String> = serde_json::from_str(&take_text(args)?)?;
    let command = payload(args, &keys)?;
    verify_launcher_io()?;
    mounts::launch(
        roots,
        command,
        cutoff,
        receipt,
        mounts::Profile::Reader { binding, temporary },
    )
}
