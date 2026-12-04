//! Check permitted device identity and permissions without reading its bytes.

use super::Failure;
use fastgate_answer::{Kind, Root, Stamp};
use fastgate_tree::{AccessAnswers, Ask};
use std::path::Path;

pub(super) fn special(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::CharDevice | Kind::BlockDevice | Kind::Fifo | Kind::Socket
    )
}

pub(super) fn verify_device(
    root: &Root,
    path: &Path,
    ask: Ask,
    stamp: Stamp,
) -> Result<(), Failure> {
    if ask.contains(Ask::EXEC) {
        return Err(Failure::UnsupportedRead);
    }
    root.warm_kernel_device(path, stamp)?
        .ok_or(Failure::UnsupportedRead)
        .map(|_| ())
}

pub(super) fn terminal_device(root: &Root, path: &Path, stamp: &Stamp) -> Result<(), Failure> {
    if root.warm_controlling_terminal_device(path, stamp)? {
        Ok(())
    } else {
        Err(Failure::TerminalDevice)
    }
}

pub(super) fn character_device(ask: Ask, stamp: &Stamp) -> bool {
    ask.wants_character_device() && stamp.kind() == Kind::CharDevice
}

pub(super) fn access_queries(
    root: &Root,
    path: &Path,
    ask: Ask,
    stamp: &Stamp,
) -> Result<AccessAnswers, Failure> {
    if character_device(ask, stamp) {
        root.character_device_access_queries(path, stamp, ask)
    } else {
        root.access_queries(path, stamp, ask)
    }
    .map_err(Failure::from)
}
