//! Whether the optional Rust recorder is active in a target scope below an admitted lease slice:
//! a bounded walk of the slice's cgroup folders, which names only the run's own units.

use crate::machine::units::systemd::scope::name;
use fastgate_base::bounded_io;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, Mode, OFlags, ResolveFlags};

const MAX_DEPTH: usize = 8;
const MAX_ENTRIES: usize = 768;
const MAX_NATIVE_STARTS: u32 = 16;
const CGROUP2: i64 = 0x6367_7270;

pub(crate) fn active_below(pin: &OwnedFd, unit: &str) -> bool {
    let mut left = MAX_ENTRIES;
    fs::fstatfs(pin).is_ok_and(|stat| stat.f_type == CGROUP2)
        && walk(pin, unit, Kind::Lease, &mut left, MAX_DEPTH)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Lease,
    Run,
    Target,
    Scope,
}

fn child_kind(parent: Kind, unit: &str, child: &str) -> Option<Kind> {
    if parent == Kind::Target {
        let stem = child.strip_suffix(".scope")?;
        return (name::is_component(stem, 'w')
            && (0..MAX_NATIVE_STARTS)
                .any(|serial| stem == name::component('w', &format!("{unit}/{serial}"))))
        .then_some(Kind::Scope);
    }
    let name = child
        .strip_prefix(unit.strip_suffix(".slice")?)?
        .strip_prefix('-')?
        .strip_suffix(".slice")?;
    match parent {
        Kind::Lease if name::is_component(name, 'q') => Some(Kind::Lease),
        Kind::Lease if name::is_component(name, 'r') => Some(Kind::Run),
        Kind::Run if name::is_component(name, 't') => Some(Kind::Target),
        _ => None,
    }
}

fn walk(dir: &OwnedFd, unit: &str, kind: Kind, left: &mut usize, depth: usize) -> bool {
    if kind == Kind::Scope {
        return recorder_active(dir);
    }
    if depth == 0 {
        return false;
    }
    let Ok(entries) = Dir::read_from(dir) else {
        return false;
    };
    for item in entries {
        if *left == 0 || bounded_io::call_cutoff().is_some_and(|until| until.expired()) {
            break;
        }
        *left -= 1;
        let Ok(item) = item else { break };
        let Ok(label) = item.file_name().to_str() else {
            continue;
        };
        if let Some(kind) = child_kind(kind, unit, label)
            && let Ok(child) = directory(dir, label)
            && walk(&child, label, kind, left, depth - 1)
        {
            return true;
        }
    }
    false
}

fn directory(dir: &OwnedFd, name: &str) -> rustix::io::Result<OwnedFd> {
    fs::openat2(
        dir,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
}

fn recorder_active(scope: &OwnedFd) -> bool {
    let (Ok(recorder), Ok(verdict)) = (
        directory(scope, "rust-recorder"),
        directory(scope, "verdict"),
    ) else {
        return false;
    };
    crate::machine::cgroup::recorder_contained(&recorder, &verdict)
}

#[cfg(test)]
mod tests;
