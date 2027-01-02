//! A live recipe folder has a separate reservation. Share the launcher's sampling clock
//! and directory of registrations with scratch without charging a file to both.
use super::usage::Recipe;
use super::{OwnedFd, Registration, SCRATCH, is_tmpfs, open_small, read, tree};
use rustix::fs::{self, Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const ACTIVE: &str = ".recipe-";
const USED: &str = ".recipe-used";
const OVER: &str = ".recipe-over";

#[derive(Serialize, Deserialize)]
struct Record {
    path: PathBuf,
    device: u64,
    inode: u64,
    capacity: u64,
    growth: u64,
}

pub(crate) struct Watch {
    directory: OwnedFd,
    name: OsString,
}

impl Watch {
    pub(crate) fn start(
        registration: &Registration,
        path: &Path,
        capacity: u64,
        growth: u64,
    ) -> io::Result<Self> {
        let (_, directory, _, claim) = read::open_claimed_control()?;
        if &claim.registration != registration {
            return Err(io::Error::other(
                "the recipe and temporary space have different leases",
            ));
        }
        Self::install(&directory, path, capacity, growth)
    }

    pub(super) fn install(
        parent: &OwnedFd,
        path: &Path,
        capacity: u64,
        growth: u64,
    ) -> io::Result<Self> {
        let directory = tree::subdir(parent, OsStr::new(SCRATCH))?;
        let root = tree::open_dir(path)?;
        if !is_tmpfs(&root)? {
            return Err(io::Error::other("the recipe folder is outside tmpfs"));
        }
        let stat = fs::fstat(&root)?;
        let record = Record {
            path: path.into(),
            device: stat.st_dev,
            inode: stat.st_ino,
            capacity,
            growth,
        };
        let name = OsString::from(format!("{ACTIVE}{}", stat.st_ino));
        let temp = format!(".starting-{}", stat.st_ino);
        let flags = OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC;
        let mut file = File::from(fs::openat(
            &directory,
            temp.as_str(),
            flags,
            Mode::RUSR | Mode::WUSR,
        )?);
        file.write_all(&serde_json::to_vec(&record)?)?;
        fs::renameat(&directory, temp.as_str(), &directory, &name)?;
        Ok(Self { directory, name })
    }

    /// Keep the fact that the run used the cache even if the step finished between samples.
    pub(crate) fn end(self, over: bool) -> io::Result<()> {
        let to = if over { OVER } else { USED };
        fs::renameat(&self.directory, &self.name, &self.directory, to)?;
        Ok(())
    }
}

/// Skip a full scan when even all shmem charged to this run fits the reserved growth.
/// Recount allocated blocks when a file has several names, as in a Cargo build.
pub(super) fn sample(
    dir: &OwnedFd,
    name: &OsStr,
    shmem: Option<u64>,
    state: &mut Recipe,
) -> io::Result<bool> {
    if !name.as_encoded_bytes().starts_with(ACTIVE.as_bytes()) {
        return Ok(false);
    }
    if name == OVER {
        *state = Recipe::Over;
        return Ok(true);
    }
    if *state == Recipe::None {
        *state = Recipe::Used;
    }
    if name == USED || *state == Recipe::Over {
        return Ok(true);
    }
    let Some(file) = open_small(dir, name)? else {
        return Ok(true);
    };
    let record: Record = serde_json::from_reader(std::io::BufReader::new(file))?;
    if shmem.is_some_and(|bytes| bytes <= record.growth) {
        return Ok(true);
    }
    let root = tree::open_dir(&record.path)?;
    let stat = fs::fstat(&root)?;
    if (stat.st_dev, stat.st_ino) != (record.device, record.inode) || !is_tmpfs(&root)? {
        return Err(io::Error::other(
            "the registered recipe folder was replaced",
        ));
    }
    if crate::builds::recipe_bytes(&root).is_ok_and(|n| n > record.capacity) {
        *state = Recipe::Over;
    }
    Ok(true)
}

/// A kill or a short step can end before the first periodic sample.
pub(super) fn final_state(parent: &OwnedFd, state: &mut Recipe) {
    let Ok(dir) = tree::subdir(parent, OsStr::new(SCRATCH)) else {
        return;
    };
    let Ok(entries) = fs::Dir::read_from(&dir) else {
        return;
    };
    for item in entries.flatten() {
        let name = item.file_name().to_bytes();
        if name == OVER.as_bytes() {
            *state = Recipe::Over;
            break;
        }
        if name.starts_with(ACTIVE.as_bytes()) && *state == Recipe::None {
            *state = Recipe::Used;
        }
    }
}
