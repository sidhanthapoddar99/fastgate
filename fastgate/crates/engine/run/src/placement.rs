//! Where a target's build outputs went: on disk, in a RAM directory the run was admitted to, in a
//! build lane the run holds, or both across a target's parts. The language crate that manages
//! builds decides it.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Placement {
    /// On disk where the tool puts them, and why fastgate chose no other folder.
    Disk(String),
    /// A private build can keep incremental files in this RAM directory.
    Ram(PathBuf),
    /// Read finished sessions of a concurrent build, writing to disk.
    Read(PathBuf, String),
    /// In a build folder that the project's checkouts take turns on.
    Lane(Lane),
    /// The parts of one target were placed differently.
    Mixed,
}

/// A build lane as the run that holds it uses it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lane {
    /// The lane's own folder, which holds Cargo's build folder.
    pub dir: PathBuf,
    /// The workspace's ID, which names its own crates' units apart from every other checkout's.
    pub id: String,
    /// Which lane it is, for the report.
    pub name: String,
    /// The device and inode of the lock file that the run holds.
    pub lock: (u64, u64),
    /// Optional private incremental cache. Cargo still builds in the locked lane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram: Option<PathBuf>,
}

impl Placement {
    pub fn ram(&self) -> Option<&std::path::Path> {
        match self {
            Self::Ram(path) => Some(path),
            Self::Lane(lane) => lane.ram.as_deref(),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Disk(_) | Self::Read(..) => "disk",
            Self::Ram(_) | Self::Lane(Lane { ram: Some(_), .. }) => "ram",
            Self::Lane(_) => "lane",
            Self::Mixed => "mixed",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Disk(reason) | Self::Read(_, reason) => Some(reason),
            Self::Lane(lane) => Some(&lane.name),
            Self::Ram(_) | Self::Mixed => None,
        }
    }
}
