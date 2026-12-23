//! Where one run stands in the machine queue: its place among the waiting runs, what it asked
//! for, what holds the machine now, and when it may start. A run's own progress view reads it
//! while it waits. It reads the queue without the admission lock, as every view here does, so a
//! run never waits on its own view.

use crate::doc::{QueueView, Running};
use fastgate_queue::{CpuWindow, DiskProbes, Queue};
use serde::{Deserialize, Serialize};

/// One waiting run's place in the queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueWait {
    /// From 1 among the runs not held; 0 for a held run or one that starts at its next check.
    pub place: usize,
    /// How many runs wait with a place, this one included.
    pub waiting: usize,
    /// The fewest threads it asked for.
    pub threads: u32,
    /// The memory it asked for, in bytes.
    pub memory: u64,
    /// Why it waits, in one line.
    pub why: String,
    /// How long until it may start, from the running leases' typical times. `None` when a lease
    /// it waits behind has no history, or it waits for something no lease's end frees.
    pub start_ms: Option<u64>,
    /// The runs that hold the machine now.
    pub holders: Vec<Holder>,
}

/// A run that holds a lease while another waits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Holder {
    pub project: String,
    pub target: String,
    pub threads: u32,
    pub memory: u64,
    pub running_ms: u64,
    /// Its target's median time from the store, when it has one.
    pub usual_ms: Option<u64>,
}

/// Where `run` waits in `view`, or `None` when it does not wait there.
pub fn of(view: &QueueView, run: &str) -> Option<QueueWait> {
    let row = view.waiting.iter().find(|w| w.run == run)?;
    Some(QueueWait {
        place: row.place,
        waiting: view.waiting.iter().filter(|w| w.place > 0).count(),
        threads: row.threads_min,
        memory: row.memory,
        why: row.why.clone(),
        start_ms: if row.place == 0 && row.kind.is_none() {
            Some(0)
        } else {
            row.estimate_ms
        },
        holders: view
            .running
            .iter()
            .filter(|r| !r.claim)
            .map(holder)
            .collect(),
    })
}

fn holder(r: &Running) -> Holder {
    Holder {
        project: r.project.clone(),
        target: r.target.clone(),
        threads: r.threads,
        memory: r.memory,
        running_ms: r.running_ms,
        usual_ms: r.usual_ms,
    }
}

/// What a run waited for, to say after a time: `18s for memory`. `kind` is the queue's own word.
/// `None`: the word says nothing to a person, or a newer queue made it.
pub fn for_what(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "memory" | "floor" | "cgroup" | "share-memory" | "pressure" => "for memory",
        "threads" | "share-threads" | "narrow" => "for threads",
        "lock" => "for a lock",
        "slot" => "for a slot",
        "runs-alone" => "to run alone",
        "behind-lock" | "behind-starved" | "behind-alone" => "in line",
        _ if kind.starts_with("disk") => "for disk",
        _ => return None,
    })
}

/// Reads one run's place again and again from an open queue, keeping the machine's CPU window and
/// the disk probes between reads, as a live view does.
#[derive(Default)]
pub struct WaitReader {
    window: CpuWindow,
    disk: DiskProbes,
}

impl WaitReader {
    /// Where `run` waits now. `usual` gives a target's median time, by project and target.
    pub fn read(
        &mut self,
        queue: &Queue,
        run: &str,
        usual: &dyn Fn(&str, &str) -> Option<u64>,
        at_ms: u64,
    ) -> Result<Option<QueueWait>, String> {
        let view = glimpse(queue, &mut self.window, &self.disk, usual, at_ms)?;
        Ok(of(&view, run))
    }
}

/// One glimpse of an open queue as a view shows it, without the admission lock: what a run that
/// waits in it reads to say where it stands.
fn glimpse(
    queue: &Queue,
    window: &mut CpuWindow,
    disk: &DiskProbes,
    usual: &dyn Fn(&str, &str) -> Option<u64>,
    at_ms: u64,
) -> Result<QueueView, String> {
    let snap = queue.glimpse(window, disk).map_err(|d| d.cause.clone())?;
    match crate::read::queue::seen(&snap, usual, at_ms).queue {
        crate::doc::Part::Read(view) => Ok(view),
        crate::doc::Part::None { why } | crate::doc::Part::Unknown { why } => Err(why),
    }
}

#[cfg(test)]
pub(crate) mod tests;
