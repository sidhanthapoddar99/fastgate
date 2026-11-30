use super::fs::{self, RootIdentity, directory, entry};
use super::{Generation, LanePins};
use rustix::fd::BorrowedFd;
use rustix::fs::{Dir, FileType};
use rustix::io::{Errno, Result};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// One prepared output backing and the identity the coordinator recorded for it.
pub struct CargoOutputRoot<'a> {
    pub dir: BorrowedFd<'a>,
    pub identity: RootIdentity,
}

/// Exact output placement of the retired Cargo route, including its intermediates.
pub enum CargoOutputRoots<'a> {
    Together(CargoOutputRoot<'a>),
    Split {
        target: CargoOutputRoot<'a>,
        build: CargoOutputRoot<'a>,
    },
}

/// An upper mtime bound from a verified idle output tree. Capture under exclusive ownership,
/// outside account admission. Launch must still verify the same output identities.
pub struct CargoAnchor {
    pub(super) generation: Generation,
    pub(super) manifest: [u8; 32],
    pub(super) newest: SystemTime,
    roots: [Option<RootIdentity>; 2],
}

impl CargoAnchor {
    pub fn capture(
        pins: &LanePins,
        generation: &Generation,
        outputs: CargoOutputRoots<'_>,
        deadline: Instant,
    ) -> Result<Self> {
        let manifest = pins.retired_source_manifest(generation)?;
        let roots = outputs.identities();
        let newest = match outputs {
            CargoOutputRoots::Together(root) => scan(root, deadline)?,
            CargoOutputRoots::Split { target, build } => {
                if target.identity == build.identity {
                    return Err(Errno::INVAL);
                }
                scan(target, deadline)?.max(scan(build, deadline)?)
            }
        };
        Ok(Self {
            generation: generation.clone(),
            manifest,
            newest,
            roots,
        })
    }

    pub fn verify_outputs(&self, outputs: &CargoOutputRoots<'_>) -> Result<()> {
        outputs.verify()?;
        if outputs.identities() != self.roots {
            return Err(Errno::STALE);
        }
        Ok(())
    }
}

impl CargoOutputRoots<'_> {
    fn identities(&self) -> [Option<RootIdentity>; 2] {
        match self {
            Self::Together(root) => [Some(root.identity), None],
            Self::Split { target, build } => [Some(target.identity), Some(build.identity)],
        }
    }

    fn verify(&self) -> Result<()> {
        match self {
            Self::Together(root) => root.verify(),
            Self::Split { target, build } => {
                target.verify()?;
                build.verify()
            }
        }
    }
}

impl CargoOutputRoot<'_> {
    fn verify(&self) -> Result<()> {
        if fs::RootIdentity::read(self.dir)? != self.identity
            || FileType::from_raw_mode(rustix::fs::fstat(self.dir)?.st_mode) != FileType::Directory
        {
            return Err(Errno::STALE);
        }
        Ok(())
    }
}

fn scan(root: CargoOutputRoot<'_>, deadline: Instant) -> Result<SystemTime> {
    root.verify()?;
    // Bound traversal depth and finish before the grant's preparation deadline. The owner
    // keeps the root immutable while the fence is observed and until a new writer is pinned.
    newest_mtime(root.dir, deadline, 128)
}

fn newest_mtime(dir: BorrowedFd<'_>, deadline: Instant, depth: u8) -> Result<SystemTime> {
    use rustix::fd::AsFd;
    if depth == 0 || Instant::now() >= deadline {
        return Err(Errno::TIMEDOUT);
    }
    let mut newest = UNIX_EPOCH;
    for child in Dir::read_from(dir)? {
        if Instant::now() >= deadline {
            return Err(Errno::TIMEDOUT);
        }
        let child = child?;
        let name = child.file_name().to_bytes();
        if matches!(name, b"." | b"..") {
            continue;
        }
        let name = OsStr::from_bytes(name);
        let fd = entry(dir, name)?;
        let stat = rustix::fs::fstat(fd)?;
        let observed = match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => fs::mtime(&stat)?,
            FileType::Directory => newest_mtime(
                directory(dir, Path::new(name))?.as_fd(),
                deadline,
                depth - 1,
            )?,
            _ => return Err(Errno::OPNOTSUPP),
        };
        newest = newest.max(observed);
    }
    Ok(newest)
}
