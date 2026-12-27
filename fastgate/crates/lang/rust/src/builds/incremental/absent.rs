//! The queue cannot grant incremental files in memory here. Keep Cargo on disk.

use fastgate_workspace::config::Run;
use std::path::Path;

pub fn available(_: &Path, _: &[&Run]) -> Result<(), String> {
    Err("incremental files in RAM require Linux".into())
}

pub fn begin(_: &Path, _: u64) -> Result<(), String> {
    Err("incremental files in RAM require Linux".into())
}

pub fn stand_in_for_rustc() -> Option<std::process::ExitCode> {
    None
}
