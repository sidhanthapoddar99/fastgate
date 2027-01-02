//! A run's private temporary folders on a platform where the launcher cannot prove a RAM-backed
//! folder of its own. None is made: a start and a sweep fail, and a value that would hold a run's
//! folders cannot exist, so no usage is ever read from one. A run's scratch and logs live on disk
//! here, which no RAM budget charges, so registering scratch has nothing to record and no log is
//! staged in RAM.

#[path = "usage.rs"]
mod usage;

pub(crate) use usage::Recipe;
pub use usage::TempUsage;

use fastgate_schedule::model::{Registration, TempLimits};
use std::io;
use std::path::{Path, PathBuf};

/// Whether a run gets RAM-backed temporary folders of its own here.
pub(crate) const AVAILABLE: bool = false;

const ABSENT: &str = "this platform has no RAM-backed temporary folder the launcher can prove";

fn absent() -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, ABSENT)
}

/// No folder holds a run's RAM folders here.
pub fn tmpfs_folder() -> Option<PathBuf> {
    None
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

/// A run's temporary folders. None can be made here.
pub(crate) struct TempRun(Never);

/// The use of a queue's folder in RAM. None can be made here.
#[derive(Debug)]
pub(crate) struct QueueFolder(Never);

impl QueueFolder {
    pub(crate) fn open(_queue: &str) -> io::Result<Self> {
        Err(absent())
    }

    pub(crate) fn path(&self) -> &Path {
        match self.0 {}
    }

    pub(crate) fn again(&self) -> io::Result<()> {
        match self.0 {}
    }
}

impl TempRun {
    pub(crate) fn start(
        root: &Path,
        registration: Registration,
        owner: Owner,
        limits: TempLimits,
    ) -> io::Result<Self> {
        let _ = (root, registration, limits);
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

    pub(crate) fn final_recipes(&mut self) {
        match self.0 {}
    }

    pub(crate) fn finish(self) -> io::Result<Option<TempUsage>> {
        match self.0 {}
    }
}

pub(crate) fn existing_root(_queue: &str) -> io::Result<PathBuf> {
    Err(absent())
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

/// No RAM folder stages a run's logs here; they are written in place.
pub fn staging_logs() -> io::Result<Option<PathBuf>> {
    Ok(None)
}
