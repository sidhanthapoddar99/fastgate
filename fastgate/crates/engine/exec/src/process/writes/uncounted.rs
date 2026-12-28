//! Where no kernel counter charges a launcher's writes: the same window and reading a Linux run
//! keeps, each answering that nothing was counted, so a target's writes are reported unknown.

use std::path::Path;

/// A launcher's span, which counts nothing here.
pub struct Window;

impl Window {
    pub fn open() -> Self {
        Self
    }

    pub fn bytes(&self) -> Result<u64, &'static str> {
        Err("the platform does not expose a target block write counter")
    }
}

pub struct Worker;

impl Worker {
    pub fn read() -> Option<Self> {
        None
    }

    pub fn since(self, _before: Self) -> Option<u64> {
        None
    }
}

/// What this process's ended children wrote, which nothing counts here.
pub fn by_ended_children() -> Option<u64> {
    None
}

/// A unit's write counter, which no unit keeps here.
#[derive(Debug, Clone, Copy)]
pub struct Reading;

impl Reading {
    pub fn of_cgroup(_dir: &Path) -> Option<Self> {
        None
    }

    pub fn since(self, _before: Self) -> Option<u64> {
        None
    }
}
