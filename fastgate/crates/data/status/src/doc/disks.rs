//! The physical disks behind fastgate's home and the folder in view.

use super::Part;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Disks {
    /// Each disk once, however many folders it holds.
    pub disks: Vec<DiskView>,
    /// What is on them.
    pub folders: Vec<DiskFolder>,
    pub read_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskView {
    /// The kernel's name, such as `nvme0n1`.
    pub name: String,
    pub model: Option<String>,
    /// Bytes a second written by everything between the last two readings. A single reading
    /// cannot tell, so `None` then.
    pub write_rate: Option<u64>,
    pub wear: Part<DiskWear>,
    /// The command that would make an unknown wear known, when there is one.
    pub wear_fix: Option<String>,
    /// What everything wrote to it each day, oldest first. Today runs up to now.
    pub days: Vec<DiskDay>,
}

/// The disk that holds the project cache.
impl Disks {
    pub fn home(&self) -> Option<&DiskFolder> {
        self.folders.iter().find(|folder| folder.what == "home")
    }
}

/// What a disk says of its own life.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskWear {
    /// The part of its promised life it has used, which can pass 100.
    pub percent_used: u64,
    /// Bytes written in its whole life.
    pub written: u64,
    /// When the disk was asked.
    pub asked_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskDay {
    /// Days before today, and the day itself.
    pub age: u32,
    pub day: String,
    pub bytes: u64,
    /// When the counting of this day's bytes began. It is before the day when no command ran
    /// around midnight, and after its start on the first day fastgate counted.
    pub since_ms: i64,
    /// Some writes could not be counted, so `bytes` is a floor.
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskFolder {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<SpaceLevel>,
    /// `home` for fastgate's own, or `folder` for the one in view.
    pub what: String,
    /// The names of the disks it is on, or why they are unknown.
    pub on: Part<OnDisks>,
    /// The room left for this user, and the room there is, in bytes.
    pub free: Option<u64>,
    pub total: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnDisks {
    pub disks: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpaceLevel {
    Fine,
    Watch,
    Critical,
}

impl DiskFolder {
    /// Admission blocks strictly below the floor. A disk at the floor has no margin.
    pub(crate) fn assess(&mut self, floor: Option<fastgate_base::amount::DiskFloor>) {
        let size = self.total.filter(|size| *size != 0);
        self.floor_bytes = size.zip(floor).map(|(size, floor)| floor.of(size));
        self.level = self
            .free
            .zip(self.floor_bytes)
            .zip(size)
            .map(|((free, floor), size)| {
                if free <= floor {
                    SpaceLevel::Critical
                } else if u128::from(free) * 20 < u128::from(size) {
                    SpaceLevel::Watch
                } else {
                    SpaceLevel::Fine
                }
            });
    }
}

#[test]
fn disk_storage_levels_need_the_floor_capacity_and_current_room() {
    use fastgate_base::amount::Amount;
    let mut folder = DiskFolder {
        what: "home".into(),
        free: None,
        total: Some(1000),
        floor_bytes: None,
        level: None,
        on: Part::Unknown {
            why: "no drive".into(),
        },
    };
    for (free, level) in [
        (50, SpaceLevel::Fine),
        (49, SpaceLevel::Watch),
        (21, SpaceLevel::Watch),
        (20, SpaceLevel::Critical),
        (0, SpaceLevel::Critical),
    ] {
        folder.free = Some(free);
        folder.assess(Some(Amount::Percent(2).into()));
        assert_eq!(folder.level, Some(level));
    }
    folder.assess(None);
    assert_eq!(folder.level, None);
    folder.total = None;
    folder.assess(Some(Amount::Count(20).into()));
    assert_eq!(folder.level, None);
}
