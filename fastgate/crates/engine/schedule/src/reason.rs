//! Why a run waits, in words: the one line every command and view shows for a reason.

use crate::schedule::{Outside, Reason};
use fastgate_base::format::{bytes, duration};

fn threads(n: u32) -> String {
    format!("{n} thread{}", if n == 1 { "" } else { "s" })
}

fn are(n: u32) -> &'static str {
    if n == 1 { "is" } else { "are" }
}

/// What takes the threads when programs outside fastgate do, after the reason itself.
fn taken(outside: Option<&Outside>) -> String {
    outside.map_or_else(String::new, |o| {
        format!(
            "; other programs use {} of {} cores, fastgate's runs {}",
            o.others, o.cores, o.runs
        )
    })
}

/// The text of a reason that names a run ahead.
fn behind_text(r: &Reason) -> String {
    match r {
        Reason::BehindLock { name, run } => format!("run {run} waits for the lock `{name}` first"),
        Reason::BehindStarved { run } => {
            format!("run {run} has waited past the bound and is reserving room")
        }
        Reason::BehindAlone { run } => {
            format!("run {run} runs alone, and nothing starts beside it")
        }
        _ => reason_text(r),
    }
}

/// Why a run waits, in one line.
pub fn reason_text(r: &Reason) -> String {
    match r {
        Reason::Memory { .. }
        | Reason::Floor { .. }
        | Reason::Cgroup { .. }
        | Reason::ShareMemory { .. } => memory_text(r),
        Reason::DiskFloor {
            path,
            available,
            floor,
        } => format!(
            "{} has {} free, below the disk floor of {}",
            path.display(),
            bytes(*available),
            bytes(*floor)
        ),
        Reason::DiskImpossible {
            path,
            capacity,
            floor,
        } => format!(
            "its disk floor of {} exceeds the caller-available capacity of {} at {}",
            bytes(*floor),
            bytes(*capacity),
            path.display()
        ),
        Reason::DiskUnknown { path, why } => {
            format!("disk space for {} is unknown: {why}", path.display())
        }
        Reason::DiskPaths { reasons } => reasons
            .iter()
            .map(reason_text)
            .collect::<Vec<_>>()
            .join(". "),
        Reason::Unprobed { why } => format!("a cgroup above it could not be read: {why}"),
        Reason::ParentGrant { run } => format!("the enclosing grant for {run} is unavailable"),
        Reason::ShareThreads { need, free } => {
            let threads = threads(*need);
            format!("it needs {threads} and its project's share leaves {free}")
        }
        Reason::Pressure { full10 } => format!(
            "memory pressure is {full10:.1}%, and nothing starts at {:.0}% or more",
            crate::schedule::PRESSURE_STOP
        ),
        Reason::Threads {
            need,
            free,
            outside,
        } => format!(
            "it needs {} and {free} {} free{}",
            threads(*need),
            are(*free),
            taken(outside.as_ref())
        ),
        Reason::Narrow {
            need,
            free,
            within_ms,
            outside,
        } => format!(
            "it waits for {}, {free} {} free, and it starts on what is free within {}{}",
            threads(*need),
            are(*free),
            fastgate_base::format::duration(*within_ms),
            taken(outside.as_ref())
        ),
        Reason::Slot { name, need, free } => {
            format!("it needs {need} of `{name}` and {free} {} free", are(*free))
        }
        Reason::Lane {
            lane,
            run,
            held_ms,
            longest_ms,
        } => format!(
            "every build lane is busy, lane {lane} with run {run} for {}. This run waits {} at most",
            duration(*held_ms),
            duration(*longest_ms)
        ),
        Reason::Builds { run } => {
            format!("run {run} builds in the same folder, and this run starts after that build")
        }
        Reason::Lock { name } => format!("another run holds the lock `{name}`"),
        Reason::BehindLock { .. } | Reason::BehindStarved { .. } | Reason::BehindAlone { .. } => {
            behind_text(r)
        }
        Reason::RunsAlone => {
            "it runs alone, because its memory estimate is the most it may be granted, and other \
             runs hold leases"
                .to_owned()
        }
        Reason::Damaged { run } => format!(
            "the lease of run {run} cannot be read, so the room it holds is unknown; \
             `fastgate queue cancel {run}` ends it"
        ),
        Reason::Stalled => "its process has not checked the queue for a while: it is stopped or \
             stuck, and keeps its place but no room"
            .into(),
    }
}

/// What a run that waits for memory waits for.
fn memory_text(r: &Reason) -> String {
    match r {
        Reason::Memory { need, free } => format!(
            "it needs {} and {} of fastgate's budget is free",
            bytes(*need),
            bytes(*free)
        ),
        Reason::Floor {
            machine_available,
            floor,
            need,
            charged,
            reserve,
            ..
        } => format!(
            "waiting for memory: need {}, available {}, reserve {} (job {}, still promised to others {}, effective floor {})",
            bytes(floor.saturating_add(*need).saturating_add(*charged)),
            bytes(*machine_available),
            bytes(*reserve),
            bytes(*need),
            bytes(*charged),
            bytes(*floor),
        ),
        Reason::Cgroup {
            dir, need, room, ..
        } => format!(
            "the requested cap is {} and ancestor {} has {} of room after existing charges",
            bytes(*need),
            dir.display(),
            bytes(*room)
        ),
        Reason::ShareMemory { need, free, .. } => format!(
            "it needs {} and its project's share leaves {}",
            bytes(*need),
            bytes(*free)
        ),
        _ => String::new(),
    }
}
