//! Why a run waits, in words: the one line every command and view shows for a reason.

use crate::schedule::{HoldBy, Reason};

/// The text of a reason that names a run ahead.
fn behind_text(r: &Reason) -> String {
    match r {
        Reason::BehindLock { name, run } => format!("run {run} waits for the lock `{name}` first"),
        Reason::BehindStarved { run } => format!(
            "run {run} has waited past the bound, and nothing passes it outside the edit lane"
        ),
        Reason::BehindLanding { run } => format!(
            "run {run} is a landing gate that waits for room, and nothing passes it outside the \
             edit lane"
        ),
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
            crate::bytes(*available),
            crate::bytes(*floor)
        ),
        Reason::DiskImpossible {
            path,
            capacity,
            floor,
        } => format!(
            "its disk floor of {} exceeds the caller-available capacity of {} at {}",
            crate::bytes(*floor),
            crate::bytes(*capacity),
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
            format!("it needs {need} threads and its project's share leaves {free}")
        }
        Reason::Held { by: HoldBy::Run } => {
            "it is held; `fastgate queue release` lets it start".into()
        }
        Reason::Held {
            by: HoldBy::Project,
        } => "its project is held; `fastgate queue release --project` lets it start".into(),
        Reason::Pressure { full10 } => format!(
            "memory pressure is {full10:.1}%, and nothing starts at {:.0}% or more",
            crate::schedule::PRESSURE_STOP
        ),
        Reason::MemoryTrend { available, reserve } => format!(
            "new starts held after falling memory and stall pressure near the reserve ({} available, {} reserve)",
            crate::bytes(*available),
            crate::bytes(*reserve)
        ),
        Reason::Threads { need, free } => format!("it needs {need} threads and {free} are free"),
        Reason::Slot { name, need, free } => {
            format!("it needs {need} of `{name}` and {free} are free")
        }
        Reason::Lock { name } => format!("another run holds the lock `{name}`"),
        Reason::BehindLock { .. }
        | Reason::BehindStarved { .. }
        | Reason::BehindLanding { .. }
        | Reason::BehindAlone { .. } => behind_text(r),
        Reason::RunsAlone => {
            "it runs alone, because its memory estimate is the most it may be granted, and other \
             runs hold leases"
                .to_owned()
        }
        Reason::Damaged { run } => format!(
            "the lease of run {run} cannot be read, so the room it holds is unknown; \
             `fastgate queue cancel {run}` ends it"
        ),
        Reason::SpeculativeBusy => "it can start only with a free speculative slot and an idle foreground queue on a machine that supports it".into(),
        Reason::SpeculativeRetiring { run } => format!("speculative run {run} has not retired yet"),
        Reason::Stalled => "its process has not checked the queue for a while: it is stopped or \
             stuck, and keeps its place but no room"
            .into(),
    }
}

/// What a run that waits for memory waits for.
fn memory_text(r: &Reason) -> String {
    use crate::bytes;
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
            "waiting for memory: need {}, available {}, reserve {} (job {}, existing charges {}, effective floor {})",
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
        Reason::ShareMemory { need, free } => format!(
            "it needs {} and its project's share leaves {}",
            bytes(*need),
            bytes(*free)
        ),
        _ => String::new(),
    }
}
