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
