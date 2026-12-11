//! Whether a lease slice still holds work, as a process that has only its recorded name and
//! ownership claim can tell. Only `Absent` lets the lease's room go; a read that fails is
//! `Unknown`, which keeps it.

use super::SliceOwnership;
use crate::isolation::handle::Presence;
use crate::isolation::systemd::cgroup::retirement_file_now;
use rustix::fd::OwnedFd;
use rustix::fs::{self, AtFlags, CWD, Mode, OFlags};
use rustix::io::Errno;
use std::path::Path;

/// What a slice named by `dir` and `ownership` shows. A slice whose creation was submitted but not
/// yet confirmed may still be made, so it is retiring. A claim made before the manager was asked
/// never reached the manager, so nothing runs under it. A slice the manager is proved to have made
/// is read through a pin of that exact cgroup; a slice with no claim is read by its folder name.
pub fn of(dir: &Path, ownership: &SliceOwnership) -> Presence {
    match ownership {
        SliceOwnership::Submitting { .. } | SliceOwnership::Created { .. } => Presence::Retiring,
        SliceOwnership::Claimed { .. } => Presence::Absent,
        SliceOwnership::Owned { .. } => owned(dir, ownership),
        SliceOwnership::Unverified => match populated(dir) {
            Ok(true) => Presence::Present,
            Ok(false) => Presence::Absent,
            Err(why) => Presence::Unknown(why),
        },
    }
}

/// Whether the cgroup at `dir` or any cgroup below it holds a process. A cgroup that is gone holds
/// none, because the kernel removes only an empty one; a `cgroup.events` that cannot be read or
/// says nothing about it is an error, never empty.
pub fn populated(dir: &Path) -> Result<bool, String> {
    let name = dir.to_path_buf();
    let path = dir.join("cgroup.events");
    let text = fastgate_base::bounded_io::with_deadline(move || named_population_file(&name))
        .map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
    text.map(|text| parse_population(&path, &text))
        .transpose()
        .map(|populated| populated.unwrap_or(false))
}

fn named_population_file(dir: &Path) -> std::io::Result<Option<String>> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let pin = match fs::open(dir, flags, Mode::empty()) {
        Ok(pin) => pin,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let events = retirement_file_now(&pin, "cgroup.events")?;
    if events.is_none() {
        // A caller that names a folder asks about whatever holds that name now. An unlinked pin
        // cannot account for a successor at the same name.
        match fs::statat(CWD, dir, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => {}
            Err(e) => return Err(e.into()),
            Ok(_) => return Err(std::io::Error::other("another cgroup occupies the name")),
        }
    }
    Ok(events)
}

/// Whether the pinned cgroup at `dir` holds a process; one that is gone holds none.
pub fn populated_owned(dir: &Path, pin: &OwnedFd) -> Result<bool, String> {
    Ok(owned_population(dir, pin)?.unwrap_or(false))
}

/// What the slice the manager is proved to have made shows: present while it holds a process,
/// retiring while it is empty but still there, absent once it is gone.
pub fn owned(dir: &Path, ownership: &SliceOwnership) -> Presence {
    match ownership.pin_if_present(dir) {
        Ok(Some(pin)) => match owned_population(dir, &pin) {
            Ok(Some(true)) => Presence::Present,
            Ok(Some(false)) => Presence::Retiring,
            Ok(None) => Presence::Absent,
            Err(why) => Presence::Unknown(why),
        },
        Ok(None) => Presence::Absent,
        Err(why) => Presence::Unknown(why.to_string()),
    }
}

fn owned_population(dir: &Path, pin: &OwnedFd) -> Result<Option<bool>, String> {
    let path = dir.join("cgroup.events");
    let error = |e| format!("{} cannot be read: {e}", path.display());
    let pin = pin.try_clone().map_err(error)?;
    fastgate_base::bounded_io::with_deadline(move || retirement_file_now(&pin, "cgroup.events"))
        .map_err(error)?
        .map(|text| parse_population(&path, &text))
        .transpose()
}

fn parse_population(file: &Path, text: &str) -> Result<bool, String> {
    match text
        .lines()
        .find_map(|l| l.trim().strip_prefix("populated "))
    {
        Some("1") => Ok(true),
        Some("0") => Ok(false),
        _ => Err(format!("{} says nothing of `populated`", file.display())),
    }
}
