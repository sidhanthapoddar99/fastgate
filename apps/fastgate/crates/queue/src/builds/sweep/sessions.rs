use super::{Options, Report, files, removal};
use crate::builds::tree::{identity, lock_owned};
use fastgate_store::flock::FileLock;
use rustix::fd::OwnedFd;
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;

pub(super) fn sweep(
    incremental: &OwnedFd,
    path: &Path,
    options: Options,
    report: &mut Report,
) -> io::Result<()> {
    for name in files::directories(incremental)? {
        let location = path.join(&name);
        let result = files::open_dir(incremental, &name)
            .and_then(|krate| older(&krate, &location, options, report));
        if let Err(error) = result {
            report.skip(&location, error);
        }
    }
    Ok(())
}

fn older(krate: &OwnedFd, path: &Path, options: Options, report: &mut Report) -> io::Result<()> {
    let mut sessions: Vec<_> = files::directories(krate)?
        .into_iter()
        .filter_map(|name| {
            let (stamp, lock) = parse_session(name.to_str()?)?;
            Some((stamp, name, lock))
        })
        .collect();
    sessions.sort_by_key(|(stamp, _, _)| *stamp);
    let Some((newest, name, lock)) = sessions.pop() else {
        return Ok(());
    };
    let current = files::open_dir(krate, &name)?;
    if !complete(&current, &path.join(&name))? {
        return Ok(());
    }
    let _current = session_lock(krate, &lock)?;
    for (stamp, name, lock) in sessions {
        if stamp < newest {
            let _old = session_lock(krate, &lock)?;
            let dir = files::open_dir(krate, &name)?;
            report.candidate(krate, &name, &dir, &path.join(&name), options)?;
        }
    }
    Ok(())
}

fn session_lock(krate: &OwnedFd, lock: &str) -> io::Result<FileLock> {
    let name = OsStr::new(lock);
    let stat = files::stat(krate, name, Path::new(name))?;
    lock_owned(krate, name, identity(&stat))
}

pub(super) fn lock_all(
    incremental: &OwnedFd,
    path: &Path,
    plan: &removal::Removal,
) -> io::Result<Vec<FileLock>> {
    let mut locks = Vec::new();
    for (name, child) in plan.children.as_deref().expect("incremental directory") {
        let location = path.join(name);
        let children = child
            .children
            .as_deref()
            .ok_or_else(|| unexpected(&location))?;
        let krate = removal::open_unchanged(incremental, name, child.id)?;
        lock_crate(&krate, &location, children, &mut locks)?;
    }
    verify_inventory(incremental, path, plan)?;
    Ok(locks)
}

fn verify_inventory(incremental: &OwnedFd, path: &Path, plan: &removal::Removal) -> io::Result<()> {
    let crates = plan.children.as_deref().expect("incremental directory");
    verify_names(incremental, crates)?;
    for (name, child) in crates {
        let dir = removal::open_unchanged(incremental, name, child.id)?;
        let entries = child.children.as_deref().expect("locked crate directory");
        verify_names(&dir, entries)?;
        let location = path.join(name);
        for (name, entry) in entries {
            entry.verify(&dir, name, &location.join(name))?;
        }
    }
    Ok(())
}

fn verify_names(dir: &OwnedFd, entries: &[(OsString, removal::Removal)]) -> io::Result<()> {
    let names = files::names(dir)?;
    if names.len() != entries.len() {
        return Err(Errno::STALE.into());
    }
    let expected: BTreeSet<_> = entries.iter().map(|(name, _)| name).collect();
    if names.iter().any(|name| !expected.contains(name)) {
        return Err(Errno::STALE.into());
    }
    Ok(())
}

fn lock_crate(
    krate: &OwnedFd,
    path: &Path,
    children: &[(OsString, removal::Removal)],
    locks: &mut Vec<FileLock>,
) -> io::Result<()> {
    let mut names = BTreeSet::new();
    let mut working = Vec::new();
    for (name, child) in children {
        let location = path.join(name);
        let text = name.to_str().ok_or_else(|| unexpected(&location))?;
        if child.children.is_none() && text.starts_with("s-") && text.ends_with(".lock") {
            locks.push(lock_owned(krate, name, child.id)?);
            names.insert(name.as_os_str());
        } else if let Some((_, lock, active_name)) = parse_session_name(text)
            && child.children.is_some()
        {
            if active_name {
                working.push((location, lock));
            }
        } else {
            return Err(unexpected(&location));
        }
    }
    for (location, lock) in working {
        if !names.contains(OsStr::new(&lock)) {
            return Err(io::Error::other(format!(
                "{} has no matching rustc session lock",
                location.display()
            )));
        }
    }
    Ok(())
}

fn unexpected(path: &Path) -> io::Error {
    io::Error::other(format!("unexpected incremental entry {}", path.display()))
}

fn complete(session: &OwnedFd, path: &Path) -> io::Result<bool> {
    for name in ["dep-graph.bin", "work-products.bin"] {
        match files::file(session, name, &path.join(name)) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

/// The time of the newest completed rustc session, in the compiler's timestamp units.
pub(super) fn last_built(incremental: &OwnedFd, path: &Path) -> io::Result<Option<u64>> {
    let mut last = None;
    for name in files::directories(incremental)? {
        let krate = files::open_dir(incremental, &name)?;
        let path = path.join(name);
        for name in files::directories(&krate)? {
            if let Some((stamp, _)) = name.to_str().and_then(parse_session) {
                let session = files::open_dir(&krate, &name)?;
                if complete(&session, &path.join(name))? {
                    last = last.max(Some(stamp));
                }
            }
        }
    }
    Ok(last)
}

fn parse_session(name: &str) -> Option<(u64, String)> {
    let (time, lock, working) = parse_session_name(name)?;
    (!working).then_some((time, lock))
}

fn parse_session_name(name: &str) -> Option<(u64, String, bool)> {
    let [kind, when, seed, checksum] = name.split('-').collect::<Vec<_>>().try_into().ok()?;
    if kind != "s" || seed.is_empty() || checksum.is_empty() {
        return None;
    }
    let time = u64::from_str_radix(when, 36).ok()?;
    let _ = u64::from_str_radix(seed, 36).ok()?;
    let working = checksum == "working";
    if !working {
        let _ = u128::from_str_radix(checksum, 36).ok()?;
    }
    Some((time, format!("s-{when}-{seed}.lock"), working))
}
