//! The queue cannot grant incremental files in memory here. Keep Cargo on disk.

use super::{Config, Entry};
use fastgate_queue::builds::Cache;
use fastgate_run::placement::Lane;
use fastgate_workspace::config::Run;
use std::path::{Path, PathBuf};

const REFUSED: &str = "incremental files in RAM require Linux";
pub(super) const WRAPPER: &str = "fastgate-incremental-rustc";
pub(super) const READER: &str = "fastgate-reader-rustc";

pub const SAVE: Option<fastgate_queue::builds::Stage> = None;

pub enum Seeds {}

pub fn available(_: &Path, _: &[&Run], _: Option<&Lane>) -> Result<Seeds, String> {
    Err(REFUSED.into())
}

impl Seeds {
    pub fn start(self, _: Cache) -> Result<Cache, String> {
        match self {}
    }
}

pub(super) fn prepare(
    _: (Config, PathBuf),
    _: &Run,
    _: &Path,
    _: Option<&Lane>,
    _: Entry,
) -> Result<PathBuf, String> {
    Err(REFUSED.into())
}

pub fn stand_in_for_rustc() -> Option<std::process::ExitCode> {
    None
}

pub fn save_on_exit() -> Option<std::process::ExitCode> {
    None
}
