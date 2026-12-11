//! Where a target's build outputs went: on disk, in a RAM directory the run was admitted to, or
//! both across a target's parts. The language crate that manages builds decides it.

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    /// On disk, and why the outputs were not placed in RAM.
    Disk(String),
    /// In this RAM directory.
    Ram(PathBuf),
    /// The parts of one target were placed differently.
    Mixed,
}

impl Placement {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Disk(_) => "disk",
            Self::Ram(_) => "ram",
            Self::Mixed => "mixed",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Disk(reason) => Some(reason),
            Self::Ram(_) | Self::Mixed => None,
        }
    }
}
