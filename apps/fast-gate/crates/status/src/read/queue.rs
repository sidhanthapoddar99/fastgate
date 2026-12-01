//! The queue and fast-gate's share, read without the admission lock.

use super::count;
use crate::doc::{Budget, Damaged, Part, QueueView, Running, Share, ShareRow, Waiting};
use fast_gate_queue::view::{Containment, Snapshot};
use fast_gate_queue::{Class, CpuWindow, DiskProbes, Limits, Priority, Queue, Store};
use std::collections::BTreeMap;
use std::path::Path;

/// The queue in the home at `home`, kept open between ticks. It is opened again when the folder
/// it pinned was replaced, because a stale handle would read a queue nobody uses.
#[derive(Default)]
pub struct QueueReader {
    queue: Option<Queue>,
    /// Kept between looks, so a stalled mount holds one probe, not one per second.
    disk: DiskProbes,
}

/// What one look at the queue gives: the queue, the share, and the machine's busy threads.
pub struct Look {
    pub queue: Part<QueueView>,
    pub share: Part<Share>,
    pub busy_threads: Result<f64, String>,
}

impl QueueReader {
    /// Reads the queue. `usual` gives a target's median time, by project and target.
    pub fn look(
        &mut self,
        queue_dir: &Path,
        limits: &Limits,
        window: &mut CpuWindow,
        usual: &dyn Fn(&str, &str) -> Option<u64>,
    ) -> Look {
        let snapshot = match open(&mut self.queue, queue_dir, limits) {
            Ok(Some(queue)) => queue
                .glimpse(window, &self.disk)
                .map_err(|d| d.cause.clone()),
            Ok(None) => {
                return Look {
                    queue: Part::None {
                        why: "no queue yet: no run has used it on this machine".into(),
                    },
                    share: Part::Read(share(&[], 0)),
                    busy_threads: window.machine().map_err(|d| d.cause.clone()),
                };
            }
            Err(why) => Err(why),
        };
        match snapshot {
            Ok(snap) => seen(&snap, usual),
            Err(why) => {
                // A queue that was replaced is opened again at the next tick.
                self.queue = None;
                Look {
                    queue: Part::Unknown { why: why.clone() },
                    share: Part::Unknown { why },
                    busy_threads: window.machine().map_err(|d| d.cause.clone()),
                }
            }
        }
    }
}

/// What one glimpse of the queue shows, each run with its target's name and usual time.
fn seen(snap: &Snapshot, usual: &dyn Fn(&str, &str) -> Option<u64>) -> Look {
    let rows: Vec<Running> = snap
        .running
        .iter()
        .map(|r| {
            let named = super::label::named(&r.target);
            let usual_ms = named.timed.as_deref().and_then(|t| usual(&r.project, t));
            running(r, named.shown, usual_ms)
        })
        .collect();
    let unreadable = snap.damaged.iter().filter(|d| d.lease).count();
    Look {
        share: Part::Read(share(&rows, count(unreadable))),
        busy_threads: Ok(snap.machine.busy_threads),
        queue: Part::Read(view(snap, rows)),
    }
}

/// The queue kept in `slot`, opened when there is none yet.
fn open<'q>(
    slot: &'q mut Option<Queue>,
    dir: &Path,
    limits: &Limits,
) -> Result<Option<&'q Queue>, String> {
    if slot.is_none() {
        *slot = Store::existing(dir)
            .map_err(|d| d.cause.clone())?
            .map(|store| Queue::new(store, *limits));
    }
    Ok(slot.as_ref())
}

fn view(s: &Snapshot, running: Vec<Running>) -> QueueView {
    let b = &s.budget;
    QueueView {
        containment: match s.containment {
            Containment::Systemd => "systemd",
            Containment::ProcessGroup => "process-group",
        }
        .into(),
        budget: Budget {
            threads: b.threads,
            memory: b.memory,
            reserve_threads: b.reserve_threads,
            reserve_memory: b.reserve_memory,
            floor: b.floor,
            lane_threads: b.lane_threads,
            lane_memory: b.lane_memory,
        },
        running,
        waiting: s.waiting.iter().map(waiting).collect(),
        held_projects: s.holds.projects.iter().cloned().collect(),
        held_runs: s.holds.runs.iter().map(ToString::to_string).collect(),
        damaged: s
            .damaged
            .iter()
            .map(|d| Damaged {
                run: d.run.clone(),
                lease: d.lease,
                why: d.why.clone(),
            })
            .collect(),
        memory_start_block: s.memory_start_block(),
    }
}

fn running(r: &fast_gate_queue::view::Running, target: String, usual_ms: Option<u64>) -> Running {
    let note = [r.disk_start_block.clone(), r.group_uncertainty.clone()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    Running {
        run: r.run.to_string(),
        project: r.project.clone(),
        worktree: r.worktree.clone(),
        target,
        class: class(r.class).into(),
        priority: priority(r.priority).into(),
        threads: r.threads,
        memory: r.memory,
        memory_now: r.memory_now,
        cpu_threads: r.cpu_threads,
        running_ms: r.running_ms,
        usual_ms,
        pid: r.pid,
        holder_alive: r.holder_alive,
        note: (!note.is_empty()).then(|| note.join("; ")),
    }
}

fn waiting(w: &fast_gate_queue::view::Waiting) -> Waiting {
    Waiting {
        run: w.run.to_string(),
        project: w.project.clone(),
        worktree: w.worktree.clone(),
        target: super::label::named(&w.target).shown,
        class: class(w.class).into(),
        priority: priority(w.priority).into(),
        threads_min: w.threads_min,
        threads_max: w.threads_max,
        memory: w.memory,
        waited_ms: w.waited_ms,
        place: w.place,
        kind: w.reason.as_ref().and_then(reason_kind),
        why: w.why.clone(),
        estimate_ms: w.estimate_ms,
    }
}

/// The reason's `kind`, as the queue's own JSON names it, so the two never differ.
fn reason_kind(reason: &fast_gate_queue::schedule::Reason) -> Option<String> {
    let value = serde_json::to_value(reason).ok()?;
    value.get("kind")?.as_str().map(str::to_owned)
}

fn class(c: Class) -> &'static str {
    match c {
        Class::Edit => "edit",
        Class::Suite => "suite",
    }
}

fn priority(p: Priority) -> &'static str {
    match p {
        Priority::Landing => "landing",
        Priority::Normal => "normal",
    }
}

/// fast-gate's share: the sums over the runs, whole and per project. A sum over a run whose slice
/// could not be measured is unknown, so only the measured part is given as a floor. An unreadable
/// lease belongs to no known project, so while one exists every project's use is unknown.
pub fn share(rows: &[Running], unreadable_leases: u32) -> Share {
    let mut projects: BTreeMap<&str, Vec<&Running>> = BTreeMap::new();
    for r in rows {
        projects.entry(&r.project).or_default().push(r);
    }
    let all: Vec<&Running> = rows.iter().collect();
    let (cpu, memory, unmeasured, cpu_measured, memory_measured) = sums(&all);
    let whole = unreadable_leases == 0;
    Share {
        runs: count(all.len()),
        unmeasured: unmeasured.saturating_add(unreadable_leases),
        unreadable_leases,
        threads_granted: all.iter().map(|r| r.threads).sum(),
        memory_granted: all.iter().map(|r| r.memory).sum(),
        cpu_threads: cpu.filter(|_| whole),
        memory: memory.filter(|_| whole),
        cpu_threads_measured: cpu_measured,
        memory_measured,
        projects: projects
            .into_iter()
            .map(|(project, runs)| {
                let (cpu_threads, memory, ..) = sums(&runs);
                ShareRow {
                    project: project.to_owned(),
                    runs: count(runs.len()),
                    threads_granted: runs.iter().map(|r| r.threads).sum(),
                    memory_granted: runs.iter().map(|r| r.memory).sum(),
                    cpu_threads: cpu_threads.filter(|_| whole),
                    memory: memory.filter(|_| whole),
                }
            })
            .collect(),
    }
}

type Sums = (Option<f64>, Option<u64>, u32, f64, u64);

fn sums(runs: &[&Running]) -> Sums {
    // An empty float sum is -0.0; adding 0.0 makes it the 0 a reader expects.
    let cpu_measured: f64 = runs.iter().filter_map(|r| r.cpu_threads).sum::<f64>() + 0.0;
    let memory_measured: u64 = runs.iter().filter_map(|r| r.memory_now).sum();
    let unmeasured = runs
        .iter()
        .filter(|r| r.cpu_threads.is_none() || r.memory_now.is_none())
        .count();
    (
        runs.iter()
            .all(|r| r.cpu_threads.is_some())
            .then_some(cpu_measured),
        runs.iter()
            .all(|r| r.memory_now.is_some())
            .then_some(memory_measured),
        count(unmeasured),
        cpu_measured,
        memory_measured,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn running(project: &str, cpu: Option<f64>, memory: Option<u64>) -> Running {
        Running {
            run: format!("{project}-run"),
            project: project.into(),
            worktree: PathBuf::from("/w"),
            target: "t".into(),
            class: "suite".into(),
            priority: "normal".into(),
            threads: 4,
            memory: 1 << 30,
            memory_now: memory,
            cpu_threads: cpu,
            running_ms: 1_000,
            usual_ms: None,
            pid: 1,
            holder_alive: true,
            note: None,
        }
    }

    #[test]
    fn one_unmeasured_run_makes_the_total_unknown_and_keeps_the_measured_floor() {
        let rows = [
            running("a", Some(2.5), Some(100)),
            running("b", None, None),
            running("a", Some(1.0), Some(50)),
        ];
        let s = share(&rows, 0);
        assert_eq!((s.runs, s.unmeasured), (3, 1));
        assert_eq!((s.cpu_threads, s.memory), (None, None));
        assert_eq!((s.cpu_threads_measured, s.memory_measured), (3.5, 150));
        assert_eq!(s.threads_granted, 12);
        let a = &s.projects[0];
        assert_eq!(
            (a.project.as_str(), a.cpu_threads, a.memory),
            ("a", Some(3.5), Some(150))
        );
        let b = &s.projects[1];
        assert_eq!((b.cpu_threads, b.memory), (None, None));
    }

    #[test]
    fn no_runs_is_a_measured_zero() {
        let s = share(&[], 0);
        assert_eq!(
            (s.cpu_threads, s.memory, s.unmeasured),
            (Some(0.0), Some(0), 0)
        );
        // An empty float sum is -0.0, which a document would write as "-0.0".
        assert!(s.cpu_threads_measured.is_sign_positive());
        assert_eq!(serde_json::to_string(&s.cpu_threads).unwrap(), "0.0");
    }

    #[test]
    fn an_unreadable_lease_makes_every_total_unknown_and_keeps_the_floor() {
        let rows = [running("a", Some(2.0), Some(100))];
        let s = share(&rows, 1);
        assert_eq!((s.runs, s.unmeasured, s.unreadable_leases), (1, 1, 1));
        assert_eq!((s.cpu_threads, s.memory), (None, None));
        assert_eq!((s.cpu_threads_measured, s.memory_measured), (2.0, 100));
        // The unreadable lease could be project a's, so a's sum is a floor too.
        assert_eq!(
            (s.projects[0].cpu_threads, s.projects[0].memory),
            (None, None)
        );
    }
}
