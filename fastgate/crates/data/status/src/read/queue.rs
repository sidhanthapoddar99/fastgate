//! The queue and fastgate's share, read without the admission lock.

use super::count;
use crate::doc::{
    Budget, Clock, Damaged, Moment, Part, QueueView, Running, Share, ShareRow, Waiting,
};
use fastgate_base::progress::Target;
use fastgate_queue::view::{Containment, Snapshot};
use fastgate_queue::{CpuWindow, DiskProbes, Queue, Store};
use fastgate_schedule::{Class, Limits, Priority};
use std::collections::BTreeMap;
use std::path::Path;

/// A live view reads the queue once a second for each this many entries, running, waiting and
/// damaged together, so a read costs about the same each second whatever the queue holds.
/// Measured on an optimised build: with 9 entries the whole view cost 1.09 % of a core at one
/// read a second and 0.67 % at one every 2 s; with 6 entries at one a second, 0.5 to 0.6 %.
pub(crate) const ENTRIES_PER_SECOND: usize = 6;
/// The clock of a queue with few entries: every tick.
pub(crate) const EVERY_MS: u64 = 1_000;
/// The slowest clock, so a queue of any size is read again within a few seconds.
pub(crate) const SLOWEST_MS: u64 = 5_000;

/// The queue in the home at `home`, kept open between ticks. It is opened again when the folder
/// it pinned was replaced, because a stale handle would read a queue nobody uses.
#[derive(Default)]
pub(crate) struct QueueReader {
    queue: Option<Queue>,
    /// Kept between looks, so a stalled mount holds one probe, not one per second.
    disk: DiskProbes,
}

/// What one look at the queue gives: the queue, the share, and the machine's busy threads.
#[derive(Clone)]
pub(crate) struct Look {
    pub queue: Part<QueueView>,
    pub share: Part<Share>,
    pub ram_build_bytes: Option<u64>,
    pub busy_threads: Result<f64, String>,
}

impl Look {
    /// How often the queue should be read next: [`EVERY_MS`] unless it was read and holds many
    /// entries.
    pub(crate) fn every_ms(&self) -> u64 {
        self.queue.read().map_or(EVERY_MS, |q| q.clock.every_ms)
    }
}

impl QueueReader {
    /// Reads the queue at `at_ms`. `usual` gives a target's median time, by project and target.
    pub(crate) fn look(
        &mut self,
        queue_dir: &Path,
        limits: &Limits,
        window: &mut CpuWindow,
        usual: &dyn Fn(&str, &str) -> Option<u64>,
        at_ms: u64,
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
                    share: Part::Read(share(&[], 0, clock(at_ms, 0))),
                    ram_build_bytes: None,
                    busy_threads: window.machine().map_err(|d| d.cause.clone()),
                };
            }
            Err(why) => Err(why),
        };
        match snapshot {
            Ok(snap) => {
                let mut look = seen(&snap, usual, at_ms);
                look.ram_build_bytes = self
                    .queue
                    .as_ref()
                    .and_then(|q| fastgate_queue::builds::retained_bytes(&q.store).ok())
                    .filter(|bytes| *bytes != 0);
                look
            }
            Err(why) => {
                // A queue that was replaced is opened again at the next tick.
                self.queue = None;
                Look {
                    queue: Part::Unknown { why: why.clone() },
                    share: Part::Unknown { why },
                    ram_build_bytes: None,
                    busy_threads: window.machine().map_err(|d| d.cause.clone()),
                }
            }
        }
    }
}

/// The clock of a queue read at `at_ms` that holds `entries`: a second for each
/// [`ENTRIES_PER_SECOND`] of them, at least one and at most [`SLOWEST_MS`].
fn clock(at_ms: u64, entries: usize) -> Clock {
    let seconds = u64::try_from(entries.div_ceil(ENTRIES_PER_SECOND)).unwrap_or(u64::MAX);
    Clock {
        read_at_ms: at_ms,
        every_ms: seconds.max(1).saturating_mul(EVERY_MS).min(SLOWEST_MS),
    }
}

/// What one glimpse of the queue shows, each run with its target's name and usual time.
pub(crate) fn seen(snap: &Snapshot, usual: &dyn Fn(&str, &str) -> Option<u64>, at_ms: u64) -> Look {
    let rows: Vec<Running> = snap
        .running
        .iter()
        .map(|r| {
            let named = super::label::of_run(&r.target, r.targets.as_deref());
            let usual_ms = named.timed.as_deref().and_then(|target| {
                let whole = || usual(&r.project, target);
                usual_of(r.class, r.targets.as_deref(), whole)
            });
            running(r, named.shown, usual_ms)
        })
        .collect();
    // A lease the scan both lists and could not read is counted once, as a running row.
    let listed: Vec<String> = snap.running.iter().map(|r| r.run.to_string()).collect();
    let apart: Vec<_> = snap
        .damaged
        .iter()
        .filter(|d| !listed.contains(&d.run))
        .collect();
    let unreadable = apart.iter().filter(|d| d.lease).count();
    let clock = clock(at_ms, snap.running.len() + snap.waiting.len() + apart.len());
    Look {
        share: Part::Read(share(&rows, count(unreadable), clock)),
        ram_build_bytes: None,
        busy_threads: Ok(snap.machine.busy_threads),
        queue: Part::Read(view(snap, rows, clock)),
    }
}

/// The usual time of a run of one target. The run knows what it was asked for, such as a filter, so
/// what it says of its target counts before `whole`, the time of the whole target. A narrowed run
/// that says no filter is one of an earlier fastgate, which tells the time of the whole target, so
/// its own is not known.
fn usual_of(
    class: Class,
    targets: Option<&[Target]>,
    whole: impl FnOnce() -> Option<u64>,
) -> Option<u64> {
    let told = targets.and_then(|targets| match targets {
        [one] => Some(one),
        _ => None,
    });
    if class == Class::Edit && told.is_none_or(|one| one.filter.is_none()) {
        return None;
    }
    told.map_or_else(whole, |one| one.usual_ms)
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
    if let Some(queue) = slot.as_mut() {
        queue.limits = *limits;
    }
    Ok(slot.as_ref())
}

fn view(s: &Snapshot, running: Vec<Running>, clock: Clock) -> QueueView {
    let b = &s.budget;
    QueueView {
        clock,
        containment: match s.containment {
            Containment::Systemd => "systemd",
            Containment::ProcessGroup => "process-group",
            Containment::JobObject => "job-object",
            Containment::Session => "session",
        }
        .into(),
        budget: Budget {
            threads: b.threads,
            memory: b.memory,
            reserve_threads: b.reserve_threads,
            reserve_memory: b.reserve_memory,
            floor: b.floor,
        },
        thread_use: Some(s.thread_use),
        memory_use: Some(s.memory_use),
        running,
        waiting: s.waiting.iter().map(waiting).collect(),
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

fn running(r: &fastgate_queue::view::Running, target: String, usual_ms: Option<u64>) -> Running {
    let note = [
        r.disk_start_block.clone(),
        r.group_uncertainty.clone(),
        r.launch_uncertainty.clone(),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    Running {
        run: r.run.to_string(),
        project: r.project.clone(),
        worktree: r.worktree.clone(),
        target,
        class: r.class.name().into(),
        priority: priority(r.priority).into(),
        started_by: r.started_by.clone(),
        fastgate: r.fastgate.clone(),
        filter: r.targets.iter().flatten().find_map(|t| t.filter.clone()),
        threads: r.threads,
        threads_max: Some(r.threads_max),
        start: r.start,
        start_reason: r.start_reason.clone(),
        memory: r.memory,
        memory_now: r.memory_now,
        cpu_threads: r.cpu_threads,
        thread_sharing: r.thread_sharing.clone(),
        thread_use: Some(r.thread_use),
        memory_use: Some(r.memory_use),
        past: r.allowed.iter().map(changed).collect(),
        running_ms: r.running_ms,
        usual_ms,
        pid: r.pid,
        holder_alive: r.holder_alive,
        charged: r.machine_charge,
        parent_project: r.parent_project.clone(),
        claim: r.claim,
        targets: r.targets.clone(),
        steps: r.steps.clone(),
        note: (!note.is_empty()).then(|| note.join("; ")),
    }
}

/// What the run noted itself. Nobody looked at what it used then.
fn changed(it: &fastgate_queue::view::Allowed) -> Moment {
    Moment {
        at_ms: it.from_ms,
        allowed: it.threads,
        busy: None,
        memory_allowed: it.memory,
        memory_in_use: None,
    }
}

fn waiting(w: &fastgate_queue::view::Waiting) -> Waiting {
    Waiting {
        memory_detail: w.memory_detail.clone(),
        run: w.run.to_string(),
        project: w.project.clone(),
        worktree: w.worktree.clone(),
        target: super::label::named(&w.target).shown,
        class: w.class.name().into(),
        priority: priority(w.priority).into(),
        started_by: w.started_by.clone(),
        fastgate: w.fastgate.clone(),
        threads_min: w.threads_min,
        threads_max: w.threads_max,
        memory: w.memory,
        service_bytes: w.service_bytes,
        waited_ms: w.waited_ms,
        place: w.place,
        kind: w.reason.as_ref().and_then(crate::wait::kind),
        why: w.why.clone(),
        expected_ms: w.expected_ms,
        ahead: w.ahead.iter().map(ToString::to_string).collect(),
        holding: w.holding.iter().map(ToString::to_string).collect(),
        estimate_ms: w.estimate_ms,
    }
}

fn priority(p: Priority) -> &'static str {
    match p {
        Priority::Normal => "normal",
    }
}

/// fastgate's share: the sums over the runs, whole and per project. A sum over a run whose slice
/// could not be measured is unknown, so only the measured part is given as a floor. An unreadable
/// lease belongs to no known project, so while one exists every project's use is unknown. A claim,
/// such as on a run's outputs, is part of its run, which counts its use, so it is not a run.
pub(crate) fn share(rows: &[Running], unreadable_leases: u32, clock: Clock) -> Share {
    let all: Vec<&Running> = rows.iter().filter(|r| !r.claim).collect();
    let mut projects: BTreeMap<&str, Vec<&Running>> = BTreeMap::new();
    for r in &all {
        projects.entry(&r.project).or_default().push(r);
    }
    let (cpu, memory, unmeasured, cpu_measured, memory_measured) = sums(&all);
    let whole = unreadable_leases == 0;
    Share {
        clock,
        runs: count(all.len()),
        unmeasured: unmeasured.saturating_add(unreadable_leases),
        unreadable_leases,
        threads_granted: granted(&all).0,
        memory_granted: granted(&all).1,
        cpu_threads: cpu.filter(|_| whole),
        memory: memory.filter(|_| whole),
        cpu_threads_measured: cpu_measured,
        memory_measured,
        projects: projects
            .into_iter()
            .map(|(project, runs)| share_row(project, &runs, whole))
            .collect(),
    }
}

/// One project's share. A project whose runs are all inside other runs' grants has its use
/// measured in those runs, so its own is unknown, never a measured 0.
fn share_row(project: &str, runs: &[&Running], whole: bool) -> ShareRow {
    let (cpu_threads, memory, ..) = sums(runs);
    let charged_runs = runs.iter().filter(|r| r.charged).count();
    let own = whole && charged_runs > 0;
    ShareRow {
        project: project.to_owned(),
        runs: count(runs.len()),
        charged_runs: count(charged_runs),
        threads_granted: granted(runs).0,
        memory_granted: granted(runs).1,
        cpu_threads: cpu_threads.filter(|_| own),
        memory: memory.filter(|_| own),
        counted_in: counted_in(project, runs),
    }
}

/// The other projects whose runs hold some of `project`'s `runs` in their grants, in name order.
fn counted_in(project: &str, runs: &[&Running]) -> Vec<String> {
    let parents: std::collections::BTreeSet<&str> = runs
        .iter()
        .filter_map(|r| r.parent_project.as_deref())
        .filter(|parent| *parent != project)
        .collect();
    parents.into_iter().map(str::to_owned).collect()
}

/// The threads and memory admission charges for `runs`: a run inside a live parent's grant is
/// left out, because the parent's grant already holds it.
fn granted(runs: &[&Running]) -> (u32, u64) {
    runs.iter()
        .filter(|r| r.charged)
        .fold((0, 0), |(threads, memory), r| {
            (
                threads.saturating_add(r.threads),
                memory.saturating_add(r.memory),
            )
        })
}

type Sums = (Option<f64>, Option<u64>, u32, f64, u64);

/// The measured use of `runs`. Only runs admission charges to the machine count: a run inside a
/// live parent's grant runs in a slice inside its parent's, whose counters already include it.
fn sums(runs: &[&Running]) -> Sums {
    let runs: Vec<&Running> = runs.iter().copied().filter(|r| r.charged).collect();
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
    use fastgate_base::starter::Starter;
    use std::path::PathBuf;

    fn running(project: &str, cpu: Option<f64>, memory: Option<u64>) -> Running {
        Running {
            run: format!("{project}-run"),
            project: project.into(),
            worktree: PathBuf::from("/w"),
            target: "t".into(),
            class: "suite".into(),
            priority: "normal".into(),
            started_by: Starter::Unknown,
            fastgate: None,
            filter: None,
            threads: 4,
            threads_max: Some(4),
            start: None,
            start_reason: None,
            memory: 1 << 30,
            memory_now: memory,
            cpu_threads: cpu,
            thread_sharing: Default::default(),
            thread_use: None,
            memory_use: None,
            past: Vec::new(),
            running_ms: 1_000,
            usual_ms: None,
            pid: 1,
            holder_alive: true,
            charged: true,
            parent_project: None,
            claim: false,
            targets: None,
            steps: Vec::new(),
            note: None,
        }
    }

    #[test]
    fn a_narrowed_run_never_takes_the_time_of_the_whole_target() {
        let told = |filter: Option<&str>, usual_ms| {
            [Target {
                name: "api".into(),
                state: fastgate_base::progress::State::Running,
                started_ms: None,
                ended_ms: None,
                filter: filter.map(str::to_owned),
                usual_ms,
                tests: None,
                waits: None,
                needs: Vec::new(),
                rung: None,
                late: Vec::new(),
            }]
        };
        let whole = || Some(557_000);
        let usual = |class, told: Option<&[Target]>| usual_of(class, told, whole);
        let lane = Some("--filter lane");
        assert_eq!(
            usual(Class::Edit, Some(&told(lane, Some(30_000)))),
            Some(30_000)
        );
        assert_eq!(usual(Class::Edit, Some(&told(lane, None))), None);
        // A run of an earlier fastgate says no filter, and the time of the whole target.
        assert_eq!(usual(Class::Edit, Some(&told(None, whole()))), None);
        assert_eq!(usual(Class::Edit, None), None);
        assert_eq!(usual(Class::Suite, Some(&told(None, whole()))), whole());
        assert_eq!(usual(Class::Suite, None), whole());
    }

    #[test]
    fn one_unmeasured_run_makes_the_total_unknown_and_keeps_the_measured_floor() {
        let rows = [
            running("a", Some(2.5), Some(100)),
            running("b", None, None),
            running("a", Some(1.0), Some(50)),
        ];
        let s = share(&rows, 0, clock(0, 2));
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
        let s = share(&[], 0, clock(0, 0));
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
        let s = share(&rows, 1, clock(0, 1));
        assert_eq!((s.runs, s.unmeasured, s.unreadable_leases), (1, 1, 1));
        assert_eq!((s.cpu_threads, s.memory), (None, None));
        assert_eq!((s.cpu_threads_measured, s.memory_measured), (2.0, 100));
        // The unreadable lease could be project a's, so a's sum is a floor too.
        assert_eq!(
            (s.projects[0].cpu_threads, s.projects[0].memory),
            (None, None)
        );
    }

    #[test]
    fn the_queue_is_read_a_second_less_often_for_each_six_entries_up_to_five() {
        let every = |entries| clock(5, entries).every_ms;
        assert_eq!(
            [every(0), every(6), every(7), every(12)],
            [1_000, 1_000, 2_000, 2_000]
        );
        assert_eq!(
            [every(13), every(30), every(31), every(1_000)],
            [3_000, 5_000, 5_000, 5_000]
        );
        assert_eq!(clock(5, 0).read_at_ms, 5);
    }

    #[test]
    fn a_project_whose_runs_all_run_inside_another_projects_run_is_not_idle() {
        let mut nested = running("b", Some(0.5), Some(10));
        (nested.charged, nested.parent_project) = (false, Some("a".into()));
        let rows = [running("a", Some(4.5), Some(200)), nested.clone()];
        let s = share(&rows, 0, clock(0, 2));
        let get = |name: &str| s.projects.iter().find(|p| p.project == name).expect(name);
        assert_eq!((s.runs, s.cpu_threads, s.memory), (2, Some(4.5), Some(200)));
        assert_eq!(
            (get("a").cpu_threads, get("a").counted_in.len()),
            (Some(4.5), 0)
        );
        let b = get("b");
        assert_eq!((b.runs, b.charged_runs, b.threads_granted), (1, 0, 0));
        assert_eq!((b.cpu_threads, b.memory), (None, None), "not a measured 0");
        assert_eq!(b.counted_in, ["a"]);
        // A run of its own keeps the project's measured use, and the nested one is still named.
        let rows = [
            running("a", Some(4.5), Some(200)),
            nested,
            running("b", Some(1.0), Some(20)),
        ];
        let s = share(&rows, 0, clock(0, 3));
        let b = s.projects.iter().find(|p| p.project == "b").expect("b");
        assert_eq!((b.runs, b.charged_runs, b.cpu_threads), (2, 1, Some(1.0)));
        assert_eq!(b.counted_in, ["a"]);
    }

    #[test]
    fn a_nested_runs_use_is_counted_once_inside_its_parents() {
        let mut child = running("a", Some(4.0), Some(150));
        child.charged = false;
        let rows = [running("a", Some(4.5), Some(200)), child.clone()];
        let s = share(&rows, 0, clock(0, 2));
        assert_eq!((s.runs, s.cpu_threads, s.memory), (2, Some(4.5), Some(200)));
        assert_eq!(s.projects[0].cpu_threads, Some(4.5));
        child.cpu_threads = None;
        let s = share(&[running("a", Some(4.5), Some(200)), child], 0, clock(0, 2));
        assert_eq!(
            (s.unmeasured, s.cpu_threads),
            (0, Some(4.5)),
            "the parent measures it"
        );
    }

    #[test]
    fn a_runs_outputs_claim_is_not_a_run_and_leaves_the_share_known() {
        let mut claim = running("a", None, None);
        (claim.claim, claim.threads, claim.memory) = (true, 0, 0);
        let s = share(&[running("a", Some(2.0), Some(100)), claim], 0, clock(0, 2));
        assert_eq!((s.runs, s.unmeasured), (1, 0));
        assert_eq!((s.cpu_threads, s.memory), (Some(2.0), Some(100)));
        assert_eq!(
            (s.projects[0].runs, s.projects[0].cpu_threads),
            (1, Some(2.0))
        );
    }

    #[test]
    fn a_run_inside_its_parents_grant_is_listed_but_not_held_twice() {
        let mut child = running("a", Some(0.5), Some(10));
        child.threads = 2;
        child.charged = false;
        let rows = [running("a", Some(2.0), Some(100)), child];
        let s = share(&rows, 0, clock(0, 2));
        assert_eq!(
            (s.runs, s.threads_granted, s.memory_granted),
            (2, 4, 1 << 30)
        );
        let a = &s.projects[0];
        assert_eq!((a.runs, a.threads_granted), (2, 4));
    }
}
