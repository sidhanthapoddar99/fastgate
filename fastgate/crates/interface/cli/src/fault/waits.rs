//! A wait in the queue that nothing but fastgate's own counting caused.

use super::{Found, Kind, Measured, beside_nobody};
use fastgate_base::format::{bytes, duration};
use fastgate_base::widths::{self, Width, Widths};
use serde_json::Value;

/// A shorter wait is not worth a report: a service that comes up, or a run that has just ended, holds
/// its room for some seconds.
const ALONE_MS: u64 = 60_000;

/// The queue notes its look every three seconds while a run waits. After a longer gap nobody knows
/// what went on, such as in a process that stood still.
const GAP_MS: u64 = 15_000;

/// What a look says the run lacked although the computer had it.
#[derive(Clone, Copy)]
enum Lack {
    Memory {
        need: u64,
        floor: u64,
        free: u64,
        kept: u64,
    },
    Threads {
        need: u64,
        free: u64,
    },
}

pub(super) fn alone(of: &Measured<'_>) -> Option<Found> {
    let widths = of.widths?;
    if !no_other_run(widths) {
        return None;
    }
    let quiet = beside_nobody(widths, of.most_threads.unwrap_or(0));
    let mut time = Time::default();
    for ticket in of.waits.as_object()?.values() {
        time.add(ticket, quiet);
    }
    time.found(of.command)
}

/// Whether the queue saw no thread in another run's hands at any look of any wait.
fn no_other_run(widths: &Widths) -> bool {
    let waited = |width: &&Width| width.kind == widths::Kind::Waited;
    let mut waits = widths.entries.iter().filter(waited).peekable();
    let free = |wait: &Width| {
        let saw = wait.queue_saw;
        saw.is_some_and(|saw| saw.granted.number() == 0.0)
    };
    widths.left_out == 0 && waits.peek().is_some() && waits.all(free)
}

/// The time between two looks that both found the same kind of room kept back.
#[derive(Default)]
struct Time {
    memory_ms: u64,
    threads_ms: u64,
    last: Option<Lack>,
}

impl Time {
    /// The looks of one `ticket`. Of a long wait only the first ones are kept, and the newest, which
    /// then stands for itself alone.
    fn add(&mut self, ticket: &Value, quiet: bool) {
        let newest = (ticket["omitted_samples"] == 0).then_some(&ticket["last"]);
        let kept = ticket["samples"].as_array().into_iter().flatten();
        let looks: Vec<_> = kept
            .chain(newest)
            .map(|look| (look["elapsed_ms"].as_u64(), lack(&look["reason"], quiet)))
            .collect();
        for pair in looks.windows(2) {
            let [(Some(from), Some(before)), (Some(to), Some(after))] = pair else {
                continue;
            };
            let ms = to.saturating_sub(*from);
            if ms > GAP_MS {
                continue;
            }
            match (before, after) {
                (Lack::Memory { .. }, Lack::Memory { .. }) => self.memory_ms += ms,
                (Lack::Threads { .. }, Lack::Threads { .. }) => self.threads_ms += ms,
                _ => continue,
            }
            self.last = Some(*after);
        }
    }

    fn found(&self, command: &str) -> Option<Found> {
        let ms = self.memory_ms.saturating_add(self.threads_ms);
        let last = self.last.filter(|_| ms >= ALONE_MS)?;
        let what = match (self.memory_ms, self.threads_ms) {
            (_, 0) => "memory",
            (0, _) => "threads",
            _ => "memory and threads",
        };
        let title = format!(
            "A {command} waited {} for {what} while no other run was live",
            duration(ms)
        );
        let happened = format!("{title}. {}", last.told());
        Some(Found {
            kind: Kind::WaitsAlone,
            title,
            happened,
        })
    }
}

impl Lack {
    fn told(self) -> String {
        match self {
            Self::Memory {
                need,
                floor,
                free,
                kept,
            } => format!(
                "At its last look it needed {} and had to leave {} free. The computer had {} free, \
                 so there was room, and fastgate kept {} of that back for what it had promised \
                 before.",
                bytes(need),
                bytes(floor),
                bytes(free),
                bytes(kept),
            ),
            Self::Threads { need, free } => format!(
                "At its last look it needed {need} threads and fastgate counted {free} as free. No \
                 other run held a thread, and other programs kept less than a quarter of them busy.",
            ),
        }
    }
}

/// What the run lacked by this look, when it was there. A short budget, a limit of the gate or the
/// cgroup, a full disk and every place in line can be as the user set it, so they say nothing. So
/// does a lack of threads unless the computer was `quiet`.
fn lack(reason: &Value, quiet: bool) -> Option<Lack> {
    let number = |key: &str| reason[key].as_u64();
    match reason["kind"].as_str()? {
        "floor" => {
            let (need, floor) = (number("need")?, number("floor")?);
            let (free, kept) = (number("machine_available")?, number("charged")?);
            (free >= need.saturating_add(floor)).then_some(Lack::Memory {
                need,
                floor,
                free,
                kept,
            })
        }
        "threads" if quiet && reason["outside"].is_null() => Some(Lack::Threads {
            need: number("need")?,
            free: number("free")?,
        }),
        _ => None,
    }
}
