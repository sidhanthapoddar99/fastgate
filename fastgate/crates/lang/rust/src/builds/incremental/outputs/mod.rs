//! Only a lane gives the run exclusive ownership from Cargo through the last
//! test. Move whole units under that lock. Never move a package directory.

pub(crate) mod checkout;
mod files;

use super::{directory, lane};
use crate::builds::old::days::unit_key;
use fastgate_base::fs::flock::FileLock;
use fastgate_base::fs::{memory, size};
use fastgate_queue::builds::packages::{self, Publish};
use files::{Mode, PACKED};
use rustix::fs::{self as rx, RenameFlags};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other("missing unit parent"))
}

fn exchange(first: &Path, second: &Path) -> io::Result<()> {
    rx::renameat_with(rx::CWD, first, rx::CWD, second, RenameFlags::EXCHANGE)?;
    Ok(())
}

fn temporary(dir: &Path) -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(dir)
}

pub(super) fn place(dir: &Path, source: &Path, out: &Path, program: bool) -> io::Result<File> {
    let unit = parent(out)?;
    let build = parent(parent(source)?)?;
    let relative = unit.strip_prefix(build).map_err(io::Error::other)?;
    if !out.ends_with("out")
        || !unit_key(relative)
        || !relative.starts_with("debug/build")
        || !directory(parent(unit)?, false)
        || rx::statvfs(dir)?
            .f_flag
            .contains(rx::StatVfsMountFlags::NOEXEC)
    {
        return Err(io::Error::other("not an executable private unit"));
    }
    let key = unit.file_name().unwrap_or_default().to_string_lossy();
    let ram = dir.join(format!("unit-{key}"));
    let linked = fs::read_link(unit).is_ok_and(|path| path == ram);
    if !linked && !unit.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("foreign unit link"));
    }
    let bytes = if linked {
        if !owned(unit, &ram) {
            return Err(rustix::io::Errno::STALE.into());
        }
        0
    } else {
        // Fingerprints exist while a first compile is still preparing.
        // They do not tell us how large the first output will be.
        if fs::read_dir(out)?.next().is_none() {
            return Err(io::Error::other("unknown output size"));
        }
        size::allocated(unit)?
    };
    let claim = packages::reserve_output(&ram, parent(unit)?, bytes, program);
    if linked && claim.is_err() {
        let written = AtomicU64::new(0);
        materialize(unit, &ram, Mode::Plain, &written)?()?;
        packages::released(&ram, written.into_inner())?;
    }
    let pin = claim?;
    if !linked {
        let marker = parent(build)?.join("ram-units");
        if !marker.try_exists()? {
            match File::create_new(marker) {
                Err(why) if why.kind() != io::ErrorKind::AlreadyExists => return Err(why),
                _ => {}
            }
        }
        promote(unit, &ram)?;
    }
    Ok(pin)
}

fn promote(unit: &Path, ram: &Path) -> io::Result<()> {
    let copy = temporary(parent(ram)?)?;
    files::copy(unit, copy.path(), Mode::Plain, &AtomicU64::new(0))?;
    rx::renameat_with(rx::CWD, copy.path(), rx::CWD, ram, RenameFlags::NOREPLACE)?;
    let stage = temporary(parent(unit)?)?;
    let link = stage.path().join("link");
    symlink(ram, &link)?;
    exchange(&link, unit)
}

fn materialize(unit: &Path, from: &Path, mode: Mode, written: &AtomicU64) -> io::Result<Publish> {
    let stage = temporary(parent(unit)?)?;
    files::copy(from, stage.path(), mode, written)?;
    let unit = unit.to_owned();
    let origin = from.to_owned();
    Ok(Box::new(move || {
        if unit != origin && fs::read_link(&unit)? != origin {
            return Err(io::Error::other("the lane no longer owns this copy"));
        }
        exchange(stage.path(), &unit)?;
        File::open(parent(&unit)?)?.sync_all()
    }))
}

fn index(ram: &Path, package: &Path) -> io::Result<PathBuf> {
    let hash = ram
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_prefix("unit-"))
        .filter(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| io::Error::other("invalid unit key"))?;
    Ok(package.join(hash))
}

/// Lets go for every copy of the lock. A process that another thread starts meanwhile has one until
/// its exec, and the saving would find its own lane held.
fn hold(lane: &Path) -> io::Result<(FileLock, (u64, u64))> {
    let (lock, id) = lane::locked(lane).ok_or(io::ErrorKind::WouldBlock)?;
    Ok((FileLock::from_locked(lock), id))
}

/// Runs only after the queue has pinned the idle owner. The lane lock
/// excludes another checkout, even if that checkout has disabled RAM.
pub(super) fn save(ram: &Path, package: &Path, written: &AtomicU64) -> io::Result<Publish> {
    if ram
        .file_name()
        .is_some_and(|n| n.as_encoded_bytes().starts_with(b"link-"))
    {
        return checkout::restore::save(ram, package, written);
    }
    let unit = index(ram, package)?;
    let lane = package.ancestors().nth(4).ok_or(rustix::io::Errno::INVAL)?;
    let (held, identity) = hold(lane)?;
    // A previous publication may have exchanged the link before it
    // could retire the RAM copy. Never overwrite a later Cargo build.
    let target = match unit.symlink_metadata() {
        Ok(meta) if meta.is_dir() => return Ok(Box::new(|| Ok(()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Box::new(|| Ok(()))),
        Err(e) => return Err(e),
        Ok(_) => fs::read_link(&unit)?,
    };
    if target.file_name() != ram.file_name() || !directory(&target, true) {
        return Err(rustix::io::Errno::STALE.into());
    }
    // Promotion copies the entire published unit before switching its
    // link. A different checkout now owns that copy and any later edits.
    if target != ram {
        return Ok(Box::new(|| Ok(())));
    }
    drop(held);
    let publish = materialize(&unit, ram, Mode::Spill, written)?;
    let lane = lane.to_owned();
    Ok(Box::new(move || {
        let (_held, now) = hold(&lane)?;
        if identity != now {
            return Err(rustix::io::Errno::STALE.into());
        }
        publish()
    }))
}

/// Before handing the lane to Cargo, restore packed units as ordinary units.
pub(in crate::builds) fn restore(unit: &Path, all: bool) -> io::Result<()> {
    let ram = fs::read_link(unit).ok();
    let from = ram.as_deref().unwrap_or(unit);
    if ram.is_some() && !from.try_exists()? {
        // Remove only the lane's own dead unit link. A record from a
        // previous unit must never survive beside a different output.
        if index(from, parent(unit)?)? != unit {
            return Err(rustix::io::Errno::STALE.into());
        }
        return fs::remove_file(unit);
    }
    if !(all && ram.is_some() || from.join(PACKED).is_file()) {
        return Ok(());
    }
    if ram.is_some() && !owned(unit, from) {
        return Err(rustix::io::Errno::STALE.into());
    }
    let written = AtomicU64::new(0);
    materialize(unit, from, Mode::Plain, &written)?()?;
    if ram.is_some() {
        packages::released(from, written.into_inner())?;
    }
    Ok(())
}

pub(crate) fn owned(unit: &Path, ram: &Path) -> bool {
    parent(unit).is_ok_and(|package| {
        index(ram, package)
            .as_deref()
            .is_ok_and(|expected| unit == expected)
            && memory::in_ram(ram)
            && packages::owned(ram, package)
    })
}

/// rustc failed during this unit, while Cargo still holds its build lock.
/// Finish the retry at the same path but with no writes through a RAM link.
pub(super) fn retry(out: &Path) -> io::Result<()> {
    restore(parent(out)?, true)
}

#[test]
fn a_saving_lets_go_of_its_lane_while_another_process_starts() {
    use std::os::fd::AsFd as _;
    let lane = tempfile::tempdir().unwrap();
    let (held, _) = hold(lane.path()).unwrap();
    // A fork in another thread duplicates the descriptor until the child calls exec.
    let _child = held.as_fd().try_clone_to_owned().unwrap();
    drop(held);
    hold(lane.path()).unwrap();
}

#[test]
fn retry_after_publication_does_not_spill_the_same_unit_twice() {
    let lane = tempfile::tempdir().unwrap();
    let memory = tempfile::tempdir_in("/dev/shm").unwrap();
    let ram = memory.path().join("unit-0123456789abcdef");
    let package = lane.path().join("target/debug/build/app");
    let disk = index(&ram, &package).unwrap();
    fs::create_dir_all(&package).unwrap();
    fs::create_dir(&ram).unwrap();
    fs::set_permissions(&ram, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(ram.join("file"), b"contents").unwrap();
    symlink(&ram, &disk).unwrap();
    let written = AtomicU64::new(0);
    save(&ram, &package, &written).unwrap()().unwrap();
    // The previous saver ended after exchanging the link but before
    // retiring the in-memory copy. Cargo may have rebuilt since then.
    fs::write(disk.join("file"), b"newer").unwrap();
    save(&ram, &package, &written).unwrap()().unwrap();
    assert_eq!(fs::read(disk.join("file")).unwrap(), b"newer");
    assert_eq!(written.into_inner(), 8);
}

#[test]
fn retry_after_another_checkout_promotes_the_lane_keeps_both_generations_work() {
    let lane = tempfile::tempdir().unwrap();
    let memory = tempfile::tempdir_in("/dev/shm").unwrap();
    let unit = "unit-0123456789abcdef";
    let old = memory.path().join("first").join(unit);
    let new = memory.path().join("second").join(unit);
    let package = lane.path().join("target/debug/build/app");
    let disk = index(&old, &package).unwrap();
    fs::create_dir_all(&package).unwrap();
    fs::create_dir_all(&old).unwrap();
    fs::set_permissions(&old, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(parent(&new).unwrap()).unwrap();
    fs::write(old.join("inherited"), b"old only").unwrap();
    fs::write(old.join("changed"), b"first").unwrap();
    symlink(&old, &disk).unwrap();
    let written = AtomicU64::new(0);
    save(&old, &package, &written).unwrap()().unwrap();
    // Simulate losing the saver after publication but before retirement.
    promote(&disk, &new).unwrap();
    fs::write(new.join("changed"), b"second").unwrap();
    save(&old, &package, &written).unwrap()().unwrap();
    fs::remove_dir_all(&old).unwrap();
    assert_eq!(fs::read_link(&disk).unwrap(), new);
    assert_eq!(fs::read(disk.join("inherited")).unwrap(), b"old only");
    assert_eq!(fs::read(disk.join("changed")).unwrap(), b"second");
    assert_eq!(written.into_inner(), 13);
}
