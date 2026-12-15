//! The build folders fastgate keeps in its home, one for each checkout and each set of options, so
//! nothing is ever built in the source tree and two configurations never share an object.
//!
//! The folder `<id>` holds:
//! - `lock`: locked by the run that has the folder. It holds the checkout's path, and its time says
//!   when a run last took it.
//! - `record.json`: what the last build in it was made from.
//! - `build`: CMake's own build folder.
//! - of a build that shares its compiles, the link to the checkout and what [`crate::sharing`]
//!   keeps beside it.
//!
//! The folder [`OBJECTS`] beside them holds the compiled files that those builds share.

pub mod unnamed;
pub mod upkeep;

use crate::asked::Asked;
use crate::changes::{Files, Moment, Stamp};
use crate::sharing::paths::LINK;
use fastgate_base::fs::{atomic, file, flock, regular};
use fastgate_exec::process::owned;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(50);
const LOCK: &str = "lock";
const RECORD: &str = "record.json";
/// The folder of the shared compiled files, and the file in it whose time says when a build last
/// used them.
pub(crate) const OBJECTS: &str = "compiled";
pub(crate) const USED: &str = "used";
/// The folder of the passes that test programs keep under their own keys, which every checkout of
/// the project shares.
pub(crate) const PASSES: &str = "passes";
/// The link to this fastgate, the settings of `fastgate __compile` and the line each of its calls
/// notes.
pub(crate) const FASTGATE: &str = "fastgate";
pub(crate) const SETTINGS: &str = "compile.json";
pub(crate) const COMPILES: &str = "compiles.log";
/// Where CMake writes what a configure call does, beside `build`.
pub(crate) const TRACE: &str = "trace.json";
const MAX_RECORD: usize = 256 << 20;

/// How far the folder's last build came.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub(crate) enum Build {
    #[default]
    Never,
    /// It started at this moment. A later run that finds this knows that it was cut off.
    Running(Moment),
    /// It ended at this moment.
    Ended(Moment),
}

/// What the folder's last build was made from. A folder without a readable one is emptied.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Record {
    /// The program `cmake`, and the version it gave.
    pub cmake: (String, String),
    /// The compilers of the last configure call that succeeded.
    pub compilers: Vec<PathBuf>,
    /// The tools and the settings files the folder was configured with. Another of them needs an
    /// empty folder, because CMake settles the compiler and its flags once.
    pub made_with: Vec<String>,
    /// The last configure call succeeded.
    pub configured: bool,
    /// What `Folder::generated` gave after that call.
    #[serde(default)]
    pub generated: Option<Stamp>,
    /// What that call read without naming it to the build tool. `None` when that is not known, so
    /// the next run configures again.
    #[serde(default)]
    pub asked: Option<Asked>,
    /// Why this project cannot be built through the link of a shared build.
    #[serde(default)]
    pub apart: Option<String>,
    /// Every built file must go before the next build.
    pub clean: bool,
    pub build: Build,
    pub files: Files,
}

/// A build folder this run has to itself. Its lock goes when this is dropped.
pub(crate) struct Folder {
    dir: PathBuf,
    _lock: flock::FileLock,
}

impl Folder {
    /// Takes the folder `id` below `all` for the checkout at `root`, waiting at most until `limit`
    /// while another run has it. `waits` is told once that it waits.
    pub(crate) fn take(
        all: &Path,
        id: &str,
        root: &Path,
        limit: Instant,
        waits: &dyn Fn(),
    ) -> Result<Self, String> {
        let dir = all.join(id);
        let failed = |why: io::Error| format!("{}: {why}", dir.display());
        let mut told = false;
        loop {
            match atomic::private_dir_builder().create(&dir) {
                Err(why) if why.kind() != io::ErrorKind::AlreadyExists => return Err(failed(why)),
                _ => {}
            }
            if let Some(lock) = locked(&dir).map_err(failed)? {
                let mut file = lock.file();
                file.set_len(0).map_err(failed)?;
                let root = root.as_os_str().as_encoded_bytes();
                file.write_all(root).map_err(failed)?;
                return Ok(Self { dir, _lock: lock });
            }
            if Instant::now() >= limit {
                return Err(format!(
                    "another run kept the build folder {} busy for this target's whole time",
                    dir.display()
                ));
            }
            owned::hold_if_stopping();
            if !told {
                waits();
                told = true;
            }
            std::thread::sleep(POLL);
        }
    }

    pub(crate) fn build(&self) -> PathBuf {
        self.dir.join("build")
    }

    /// Where CMake writes what a configure call does, until it is read.
    pub(crate) fn trace(&self) -> PathBuf {
        self.dir.join(TRACE)
    }

    /// The folder of one build that holds `build` and what lies beside it.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// The link to the checkout.
    pub(crate) fn checkout(&self) -> PathBuf {
        self.dir.join(LINK)
    }

    pub(crate) fn fastgate(&self) -> PathBuf {
        self.dir.join(FASTGATE)
    }

    pub(crate) fn settings(&self) -> PathBuf {
        self.dir.join(SETTINGS)
    }

    pub(crate) fn compiles(&self) -> PathBuf {
        self.dir.join(COMPILES)
    }

    pub(crate) fn record(&self) -> Option<Record> {
        let bytes = regular::read(&self.dir.join(RECORD), MAX_RECORD).ok()??;
        serde_json::from_slice(&bytes).ok()
    }

    pub(crate) fn write(&self, record: &Record) -> Result<(), String> {
        let bytes = serde_json::to_vec(record).map_err(|why| why.to_string())?;
        atomic::write_unflushed(&self.dir.join(RECORD), &bytes).map_err(|why| why.cause)
    }

    /// Empties the folder, its record first, so a removal that stops leaves no record of files
    /// that are gone.
    pub(crate) fn empty(&self) -> Result<(), String> {
        remove(&self.dir.join(RECORD), |path| fs::remove_file(path))?;
        remove(&self.build(), |path| fs::remove_dir_all(path))
    }

    /// Forgets the values CMake kept from earlier configure calls. Every object stays.
    pub(crate) fn forget_cache(&self) -> Result<(), String> {
        remove(&self.build().join("CMakeCache.txt"), |path| {
            fs::remove_file(path)
        })
    }

    /// Removes CMake's lists of the project's tests. CMake writes the list of a folder only while
    /// testing is on there, so the list of an earlier configure call would go on naming old tests.
    pub(crate) fn forget_tests(&self) -> Result<(), String> {
        forget_tests(&self.build()).map_err(|why| format!("{}: {why}", self.build().display()))
    }

    /// The stamp of a file that CMake writes each time it generates the build, and nothing else
    /// does.
    pub(crate) fn generated(&self) -> Option<Stamp> {
        Stamp::of(&self.build().join("CMakeFiles/cmake.check_cache"))
    }
}

fn forget_tests(dir: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_name() == "CTestTestfile.cmake" {
            fs::remove_file(path)?;
        // A folder with a cache of its own is another project's build, which this one only starts.
        } else if entry.file_type()?.is_dir() && !path.join("CMakeCache.txt").exists() {
            forget_tests(&path)?;
        }
    }
    Ok(())
}

fn remove(path: &Path, remove: impl Fn(&Path) -> io::Result<()>) -> Result<(), String> {
    match remove(path) {
        Err(why) if why.kind() != io::ErrorKind::NotFound => {
            Err(format!("{}: {why}", path.display()))
        }
        _ => Ok(()),
    }
}

/// The lock of the folder at `dir`, or `None` when another run has it or it was removed meanwhile.
fn locked(dir: &Path) -> io::Result<Option<flock::FileLock>> {
    let path = dir.join(LOCK);
    let open = match flock::open_lock_file(&path) {
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(None),
        open => open?,
    };
    let lock = match flock::FileLock::try_exclusive(open) {
        Ok(lock) => lock,
        Err(fs::TryLockError::WouldBlock) => return Ok(None),
        Err(fs::TryLockError::Error(why)) => return Err(why),
    };
    let same = |file: &File| Some(file::id_from_file(file).ok()? == file::id_at(&path).ok()?);
    Ok(same(lock.file()).unwrap_or(false).then_some(lock))
}

#[cfg(test)]
mod tests;
