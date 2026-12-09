//! Advisory activity from the native recorder below this exact admitted slice.

use super::Ended;
use fastgate_base::bounded_io;
use fastgate_base::deadline::MonotonicDeadline;
use fastgate_base::kernel_files;
use fastgate_exec::isolation::systemd::scope::name;
use rustix::fd::OwnedFd;
use rustix::fs::{self, Dir, Mode, OFlags, ResolveFlags};
use std::path::Path;
use std::time::{Duration, Instant};

const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
const SAMPLE_WINDOW: Duration = Duration::from_millis(10);
const RECENT: Duration = Duration::from_secs(1);
const MAX_DEPTH: usize = 8;
const MAX_ENTRIES: usize = 768;
const MAX_NATIVE_STARTS: u32 = 16;
const CGROUP2: i64 = 0x6367_7270;
const NOTE: &str =
    "An optional Rust recorder was active shortly before retirement and may have contributed.";

#[derive(Clone, Copy, Default)]
pub(super) struct Activity {
    last_probe: Option<Instant>,
    last_active: Option<Instant>,
    observed_exit: Option<Instant>,
}

impl Activity {
    pub(super) fn sample(&mut self, pin: &OwnedFd, unit: &str) {
        let now = Instant::now();
        if self
            .last_probe
            .is_some_and(|last| now.duration_since(last) < SAMPLE_INTERVAL)
        {
            return;
        }
        self.last_probe = Some(now);
        if bounded_io::remaining(SAMPLE_WINDOW) < SAMPLE_WINDOW {
            return;
        }
        let Some(until) = MonotonicDeadline::after(SAMPLE_WINDOW) else {
            return;
        };
        let Ok(pin) = pin.try_clone() else { return };
        let unit = unit.to_owned();
        if bounded_io::pressure_before(until, move || Ok(active_below(&pin, &unit)))
            .unwrap_or(false)
        {
            self.last_active = Some(now);
        }
    }

    pub(super) fn observe_exit(&mut self) {
        self.observed_exit = Some(Instant::now());
    }

    pub(super) fn annotate(&self, ended: &mut Ended) {
        let Ended::Retired(why) = ended else { return };
        if self
            .last_active
            .zip(self.observed_exit)
            .is_some_and(|(active, observed_exit)| {
                observed_exit
                    .checked_duration_since(active)
                    .is_some_and(|age| age <= RECENT)
            })
            && memory_retirement(why)
        {
            why.push_str(if why.ends_with('.') { " " } else { ". " });
            why.push_str(NOTE);
        }
    }
}

fn memory_retirement(why: &str) -> bool {
    why.starts_with("available memory fell to ")
        || why.starts_with("run memory pressure stayed above ")
        || why.starts_with("systemd recorded an OOM kill in ")
        || why.starts_with("an allocation hit the run's hard memory cap ")
        || why.starts_with("the run hit its hard memory cap ")
        || (why.starts_with("the kernel recorded ") && why.contains(" OOM kill(s) in the run;"))
}

fn active_below(pin: &OwnedFd, unit: &str) -> bool {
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
    let field = |group: &OwnedFd, file| bounded_io::text_at(group, Path::new(file));
    field(&recorder, "cgroup.events")
        .is_ok_and(|events| kernel_files::keyed(&events, "populated") == Some(1))
        && field(&recorder, "memory.max")
            .is_ok_and(|limit| limit.trim().parse::<u64>().is_ok_and(|limit| limit > 0))
        && field(&recorder, "memory.high").is_ok_and(|high| high.trim() == "max")
        && field(&recorder, "memory.oom.group").is_ok_and(|group| group.trim() == "1")
        && field(&verdict, "memory.oom.group").is_ok_and(|group| group.trim() == "1")
        && fastgate_exec::isolation::systemd::cgroup::unlinked(&recorder).is_ok_and(|gone| !gone)
}

#[cfg(test)]
mod tests;
