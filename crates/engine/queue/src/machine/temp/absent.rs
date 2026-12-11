//! A run's private temporary folders on a platform where the launcher cannot prove a RAM-backed
//! folder of its own. None is made: a start and a sweep fail, and a value that would hold a run's
//! folders cannot exist, so no usage is ever read from one. A run's scratch and logs live on disk
//! here, which no RAM budget charges, so registering scratch has nothing to record and no log is
//! staged in RAM.

#[path = "usage.rs"]
mod usage;

pub use usage::TempUsage;

use fastgate_schedule::model::{Registration, TempLimits};
use std::ffi::OsStr;
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};

/// Whether a run gets RAM-backed temporary folders of its own here.
pub(crate) const AVAILABLE: bool = false;

const ABSENT: &str = "this platform has no RAM-backed temporary folder the launcher can prove";

fn absent() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, ABSENT)
}

/// A value no code can make.
#[derive(Debug)]
enum Never {}

/// What owns a run's temporary folders.
#[derive(Debug)]
pub(crate) enum Owner {
    Slice(PathBuf),
    Group(u32, u64),
}

/// The limits a run's temporary folders would have. None are applied here.
pub(crate) struct TempBudget;

impl TempBudget {
    pub(crate) fn new(limits: TempLimits, grant: u64, memory_max: Option<u64>) -> Self {
        let _ = (limits, grant, memory_max);
        Self
    }
}

/// A run's temporary folders. None can be made here.
pub(crate) struct TempRun(Never);

impl TempRun {
    pub(crate) fn root() -> io::Result<PathBuf> {
        Err(absent())
    }

    pub(crate) fn start(
        root: &Path,
        registration: Registration,
        owner: Owner,
        budget: TempBudget,
    ) -> io::Result<Self> {
        let _ = (root, registration, budget);
        let whose = match owner {
            Owner::Slice(dir) => format!("the slice {}", dir.display()),
            Owner::Group(group, birth) => format!("process group {group} born at {birth}"),
        };
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{ABSENT}, so none is made for the run in {whose}"),
        ))
    }

    pub(crate) fn env(&self, command: &mut std::process::Command) {
        let _ = command;
        match self.0 {}
    }

    pub(crate) fn sample(&mut self) -> io::Result<Option<String>> {
        match self.0 {}
    }

    pub(crate) fn finish(self) -> io::Result<TempUsage> {
        match self.0 {}
    }
}

pub(crate) fn sweep(root: &Path) -> io::Result<()> {
    let _ = root;
    Err(absent())
}

/// Scratch here is on disk, which no RAM budget charges, so there is nothing to register.
pub(crate) fn register_scratch(registration: &Registration, path: &Path) -> io::Result<()> {
    let _ = (registration, path);
    Ok(())
}

/// The private temporary folders of the enclosing launch. None exist here.
pub struct TempDirectories(Never);

impl TempDirectories {
    /// No RAM folder stages a run's logs here; they are written in place.
    pub fn staging_logs() -> io::Result<Option<PathBuf>> {
        Ok(None)
    }

    pub fn current() -> io::Result<Self> {
        Err(absent())
    }

    pub fn entries(&self) -> [(&Path, &Metadata); 2] {
        match self.0 {}
    }
}

/// An empty temporary folder of the enclosing lease. None exists here.
pub struct FreshTemp(Never);

impl FreshTemp {
    pub fn claim(lease_slice: &Path, effective: &OsStr) -> io::Result<Self> {
        let _ = (lease_slice, effective);
        Err(absent())
    }

    pub fn path(&self) -> &Path {
        match self.0 {}
    }

    pub fn check_empty(&self) -> io::Result<()> {
        match self.0 {}
    }
}
