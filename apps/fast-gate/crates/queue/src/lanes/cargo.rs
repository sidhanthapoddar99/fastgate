use super::fs::{self, RootIdentity, directory, entry};
use super::{Generation, LanePins};
use rustix::fd::{AsFd, BorrowedFd};
use rustix::fs::{Dir, FileType};
use rustix::io::{Errno, Result};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

mod execution;
mod route;
mod tool;
pub use execution::{RetiredCargo, StartedCargo};
pub use route::ManagedCargo;
use route::OutputRoute;
pub use tool::ApprovedCargo;

/// An upper mtime bound from a verified idle output tree. Capture under exclusive ownership,
/// outside account admission. Launch must still verify the same output identities.
pub struct CargoAnchor {
    pub(super) generation: Generation,
    pub(super) manifest: [u8; 32],
    pub(super) newest: SystemTime,
    route: OutputRoute,
    roots: [RootIdentity; 2],
}

impl CargoAnchor {
    pub fn capture(pins: &LanePins, generation: &Generation, deadline: Instant) -> Result<Self> {
        let manifest = pins.retired_source_manifest(generation)?;
        let cargo = pins.retired_cargo(generation)?;
        if cargo.0.source != manifest {
            return Err(Errno::STALE);
        }
        let [(target, first), (build, second)] = cargo.0.route.open()?;
        if cargo.0.roots != [first, second] {
            return Err(Errno::STALE);
        }
        let newest = newest_mtime(target.as_fd(), deadline, 128)?;
        let newest = if first == second {
            newest
        } else {
            newest.max(newest_mtime(build.as_fd(), deadline, 128)?)
        };
        Ok(Self {
            generation: generation.clone(),
            manifest: cargo.0.source,
            newest,
            route: cargo.0.route.clone(),
            roots: cargo.0.roots,
        })
    }

    pub fn verify_outputs(&self, launch: &ManagedCargo) -> Result<()> {
        let roots = launch.route.open()?.map(|(_, identity)| identity);
        self.verify_route(&launch.route, roots)
    }

    fn verify_route(&self, route: &OutputRoute, roots: [RootIdentity; 2]) -> Result<()> {
        if route != &self.route || roots != self.roots {
            return Err(Errno::STALE);
        }
        Ok(())
    }
}

fn newest_mtime(dir: BorrowedFd<'_>, deadline: Instant, depth: u8) -> Result<SystemTime> {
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
