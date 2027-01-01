//! Why a run waits, in words: the one line every command and view shows for a reason.

use crate::schedule::{Outside, Reason};
use fastgate_base::format::{bytes, duration};

/// The initial grant, which need no longer match the running width or memory.
pub fn start_text(start: crate::model::Start) -> String {
    use crate::model::Start;
    match start {
        Start::Memory {
            threads: n,
            runner,
            each,
        } => {
            // A proven width or the minimum can exceed the estimate.
            let margin = if u64::from(n).saturating_mul(each) > runner {
                "below the usual "
            } else {
                ""
            };
            format!(
                "Started on {} with {} for its tests, {margin}{} per thread.",
                threads(n),
                bytes(runner),
                bytes(each)
            )
        }
        Start::Threads { available, asked } => {
            format!("Started on {available} of the {asked} requested.")
        }
        Start::Tools { threads: n } => format!("At start, its tools asked for {}.", threads(n)),
    }
}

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
    waiting_text(r, 0)
}

pub fn waiting_text(r: &Reason, services: u64) -> String {
    match r {
        Reason::Memory { .. }
        | Reason::Floor { .. }
        | Reason::Cgroup { .. }
        | Reason::ShareMemory { .. } => memory_text(r, services),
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
            format!("it needs {threads} and the limit it was given leaves {free}")
        }
        Reason::Pressure { full10, available } => format!(
            "memory pressure is {full10:.1}% and {} is free, and nothing starts at {:.0}% or more \
             while less than a quarter of the memory is free",
            bytes(*available),
            crate::model::PRESSURE_STOP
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
            "run {run} has build lane {lane}, for {} now. This run waits {} for a lane at most",
            duration(*held_ms),
            duration(*longest_ms)
        ),
        Reason::Builds { run } => {
            format!("run {run} builds in the same folder, and this run starts after that build")
        }
        Reason::BehindStarved { .. } | Reason::BehindAlone { .. } => behind_text(r),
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

/// The usual rounding can hide a real shortfall. Put it beside the request
/// so even a narrow view shows the difference before the longer explanation.
fn compared(need: u64, free: u64) -> (String, String) {
    let (wanted, left) = (bytes(need), bytes(free));
    if need > free && wanted == left {
        return (format!("{wanted} ({} short)", bytes(need - free)), left);
    }
    (wanted, left)
}

/// What a run that waits for memory waits for.
fn memory_text(r: &Reason, services: u64) -> String {
    match r {
        Reason::Memory { need, free } => {
            let (need, free) = compared(*need, *free);
            format!("it needs {need} and {free} of fastgate's budget is free")
        }
        Reason::Floor {
            machine_available,
            floor,
            need,
            charged,
            reserve,
            ..
        } => {
            let total = floor.saturating_add(*need).saturating_add(*charged);
            let (wanted, available) = compared(total, *machine_available);
            let job = if services > 0 {
                format!("{} extra for this run", bytes(*need))
            } else {
                format!("job {}", bytes(*need))
            };
            format!(
                "waiting for memory: need {wanted}, available {available}, reserve {} ({job}, still promised to others {}, effective floor {})",
                bytes(*reserve),
                bytes(*charged),
                bytes(*floor),
            )
        }
        Reason::Cgroup { dir, need, room } => {
            let (need, room) = compared(*need, *room);
            format!(
                "the requested cap is {need} and ancestor {} has {room} of room after existing charges",
                dir.display()
            )
        }
        Reason::ShareMemory { need, free, .. } => {
            let (need, free) = compared(*need, *free);
            format!("it needs {need} and the limit it was given leaves {free}")
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::wait_for::WaitFor;

    /// What a person is told of `r` once it is over. Each reason stands here, so a new one cannot
    /// come without its word.
    fn over(r: &Reason) -> Option<WaitFor> {
        Some(match r {
            Reason::Memory { .. }
            | Reason::Floor { .. }
            | Reason::Cgroup { .. }
            | Reason::Pressure { .. }
            | Reason::ShareMemory { .. } => WaitFor::Memory,
            Reason::Threads { .. } | Reason::ShareThreads { .. } | Reason::Narrow { .. } => {
                WaitFor::Threads
            }
            Reason::DiskFloor { .. }
            | Reason::DiskImpossible { .. }
            | Reason::DiskUnknown { .. }
            | Reason::DiskPaths { .. } => WaitFor::Disk,
            Reason::Slot { .. } => WaitFor::Slot,
            Reason::Lane { .. } => WaitFor::Lane,
            Reason::Builds { .. } => WaitFor::Build,
            Reason::RunsAlone => WaitFor::Alone,
            Reason::BehindStarved { .. } | Reason::BehindAlone { .. } => WaitFor::InLine,
            // A fault, which its own text tells.
            Reason::Unprobed { .. }
            | Reason::ParentGrant { .. }
            | Reason::Damaged { .. }
            | Reason::Stalled => return None,
        })
    }

    #[test]
    fn the_word_of_each_reason_is_in_the_one_list_of_waits() {
        let run = || fastgate_base::RunId::new("7-1").expect("run");
        let why = || "x".to_owned();
        let (path, need, free) = (|| "/d".into(), 2, 1);
        let all = [
            Reason::Pressure {
                full10: 9.0,
                available: 1,
            },
            Reason::Threads {
                need,
                free,
                outside: None,
            },
            Reason::Narrow {
                need,
                free,
                within_ms: 1,
                outside: None,
            },
            Reason::Memory { need: 2, free: 1 },
            Reason::Floor {
                available: 1,
                floor: 1,
                need: 1,
                machine_available: 1,
                charged: 1,
                reserve: 1,
            },
            Reason::Cgroup {
                dir: path(),
                need: 2,
                room: 1,
            },
            Reason::DiskFloor {
                path: path(),
                available: 1,
                floor: 2,
            },
            Reason::DiskImpossible {
                path: path(),
                capacity: 1,
                floor: 2,
            },
            Reason::DiskUnknown {
                path: path(),
                why: why(),
            },
            Reason::DiskPaths {
                reasons: Vec::new(),
            },
            Reason::Unprobed { why: why() },
            Reason::ParentGrant { run: run() },
            Reason::ShareThreads { need, free },
            Reason::ShareMemory {
                need: 2,
                free: 1,
                checkout: false,
            },
            Reason::Slot {
                name: "db".into(),
                need,
                free,
            },
            Reason::Lane {
                lane: 1,
                run: why(),
                held_ms: 1,
                longest_ms: 2,
            },
            Reason::Builds { run: run() },
            Reason::BehindStarved { run: run() },
            Reason::RunsAlone,
            Reason::BehindAlone { run: run() },
            Reason::Damaged { run: why() },
            Reason::Stalled,
        ];
        for reason in all {
            let kept = serde_json::to_value(&reason).expect("JSON");
            let word = kept["kind"].as_str().expect("its word");
            assert_eq!(WaitFor::of(word), over(&reason), "{word}");
        }
    }
}
