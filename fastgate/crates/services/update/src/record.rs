//! The small records that this crate keeps in fastgate's home.

use fastgate_base::fs::{atomic, regular};
use fastgate_store::{Area, VERSION_FILE};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::path::Path;

/// Room for the longest path a system takes, with each of its bytes escaped.
const MOST_BYTES: usize = 32 * 1024;

/// `None` when there is no record yet, or it does not read.
pub(crate) fn read<T: DeserializeOwned>(home: &Path, area: Area) -> Option<T> {
    let bytes = regular::read(&area.path(home), MOST_BYTES).ok()??;
    serde_json::from_slice(&bytes).ok()
}

/// Only in a home that is set up: one that holds a file and no `VERSION` is refused by every
/// later command. Not flushed to the disk, because a record lost to a power cut is made again.
pub(crate) fn write(home: &Path, area: Area, record: &impl Serialize) -> fastgate_diag::Result<()> {
    if !home.join(VERSION_FILE).is_file() {
        return Ok(());
    }
    // A path that is no text has no record.
    let Ok(text) = serde_json::to_string(record) else {
        return Ok(());
    };
    atomic::write_unflushed(&area.path(home), format!("{text}\n").as_bytes())
}
