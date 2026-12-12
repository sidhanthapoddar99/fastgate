//! Systems whose disk counters fastgate cannot read yet.

use super::{Boot, Disk, Space};
use std::path::Path;

const UNREAD: &str = "fastgate reads a disk's counter only on Linux";

pub(super) fn behind(_folder: &Path) -> Result<Vec<Disk>, String> {
    Err(UNREAD.into())
}

pub(super) fn boot() -> Result<Boot, String> {
    Err(UNREAD.into())
}

pub(super) fn space(_folder: &Path) -> Result<Space, String> {
    Err("fastgate reads a disk's free space only on Linux".into())
}
