//! Where a target's build outputs went: on disk, in a RAM directory the run was admitted to, in a
//! build lane the run holds, or both across a target's parts. The language crate that manages
//! builds decides it.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Why a target that does not build with Cargo is on disk. No other folder was open to it.
pub const NOT_CARGO: &str = "this runner has no managed native Cargo entry";

/// What stands before the reason against RAM in a text that says more.
pub const NO_RAM: &str = "No RAM folder: ";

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
    /// Why it has no such cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_ram: Option<String>,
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

    /// Why a Cargo build kept its files out of RAM. `None` for one that had a folder there, and for a
    /// target that Cargo does not build.
    pub fn ram_skipped(&self) -> Option<&str> {
        let why = match self {
            Self::Disk(reason) | Self::Read(_, reason) => reason,
            Self::Lane(Lane {
                ram: None, no_ram, ..
            }) => no_ram.as_ref()?,
            Self::Lane(_) | Self::Ram(_) | Self::Mixed => return None,
        };
        let only = why
            .split_once(NO_RAM)
            .map_or(why.as_str(), |(_, only)| only);
        (why != NOT_CARGO && !only.is_empty()).then_some(only)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane(ram: Option<&str>, no_ram: Option<&str>) -> Placement {
        Placement::Lane(Lane {
            dir: "/lanes/1".into(),
            id: "one".into(),
            name: "build lane 1".into(),
            lock: (1, 2),
            ram: ram.map(Into::into),
            no_ram: no_ram.map(Into::into),
        })
    }

    #[test]
    fn only_a_cargo_build_without_a_ram_folder_says_why_it_has_none() {
        let full = "the grant is full";
        let both = format!("a gate waits for no build lane. {NO_RAM}{full}");
        for (placement, why) in [
            (Placement::Disk(full.into()), Some(full)),
            (Placement::Disk(both), Some(full)),
            (Placement::Read("/ram".into(), full.into()), Some(full)),
            (lane(None, Some(full)), Some(full)),
            (lane(None, None), None),
            (lane(Some("/ram"), None), None),
            (Placement::Ram("/ram".into()), None),
            (Placement::Disk(NOT_CARGO.into()), None),
            (Placement::Disk(String::new()), None),
            (Placement::Mixed, None),
        ] {
            assert_eq!(placement.ram_skipped(), why, "{placement:?}");
        }
    }
}
