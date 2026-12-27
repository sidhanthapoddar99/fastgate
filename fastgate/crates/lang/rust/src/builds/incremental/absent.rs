//! The queue cannot grant incremental files in memory here. Keep Cargo on disk.

use fastgate_queue::builds::Cache;
use fastgate_workspace::config::Run;
use std::path::Path;

pub enum Seeds {}

pub fn available(_: &Path, _: &[&Run]) -> Result<Seeds, String> {
    Err("incremental files in RAM require Linux".into())
}

impl Seeds {
    pub fn start(self, _: Cache) -> Result<Cache, String> {
        match self {}
    }
}

pub fn stand_in_for_rustc() -> Option<std::process::ExitCode> {
    None
}
