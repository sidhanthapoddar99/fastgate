//! What `fast-gate queue` shows: what runs, what waits and why, read without changing anything.

use crate::admit::{Queue, plan_observed};
use crate::machine::{Machine, procs};
use crate::model::{Budget, Class, Priority, RunId, now_ms};
use crate::schedule::{HoldBy, Live, Reason, Verdict};
use crate::store::{Damaged, Holds};
use serde::Serialize;
use std::path::PathBuf;

/// The whole queue now.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub containment: Containment,
    pub machine: Machine,
    pub budget: Budget,
    pub running: Vec<Running>,
    pub waiting: Vec<Waiting>,
    pub holds: Holds,
    /// Live entries that cannot be read. A damaged lease holds every waiting run.
    pub damaged: Vec<Damaged>,
}

/// The mode a new run would use on this host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Containment {
    Systemd,
    ProcessGroup,
}

impl Containment {
    fn selected(scopes: bool) -> Self {
        if scopes && crate::scope::available() {
            Self::Systemd
        } else {
            Self::ProcessGroup
        }
    }
}

/// A run that holds a lease.
#[derive(Debug, Clone, Serialize)]
pub struct Running {
    pub run: RunId,
    pub project: String,
    pub worktree: PathBuf,
    pub target: String,
    pub class: Class,
    pub priority: Priority,
    pub threads: u32,
    pub memory: u64,
    /// What its cgroup measures now, when it names one.
    pub memory_now: Option<u64>,
    /// The CPU it kept busy over the last sampling window, in threads, when its cgroup measures it.
    pub cpu_threads: Option<f64>,
    pub running_ms: u64,
    pub pid: u32,
    /// False once the process that took the lease has exited and only its children hold it.
    pub holder_alive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_uncertainty: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_start_block: Option<String>,
}

/// A run that waits.
#[derive(Debug, Clone, Serialize)]
pub struct Waiting {
    pub run: RunId,
    pub project: String,
    pub worktree: PathBuf,
    pub target: String,
    pub class: Class,
    pub priority: Priority,
    pub threads_min: u32,
    pub threads_max: u32,
    pub memory: u64,
    pub waited_ms: u64,
    /// From 1 among the runs not held; 0 for a held run, or one the plan would start now.
    pub place: usize,
    pub held: Option<HoldBy>,
    /// Why it waits; `None` when the plan would start it at its next check.
    pub reason: Option<Reason>,
    pub why: String,
    /// How long until it may start, from the recent wall times of what runs; `None` when unknown.
    pub estimate_ms: Option<u64>,
}

impl Snapshot {
    /// Why a run holding a lease cannot start new work under the current memory reading.
    pub fn memory_start_block(&self) -> Option<String> {
        crate::launch::start_block(
            self.machine.memory_available,
            self.budget.floor.max(self.budget.reserve_memory),
            self.machine.memory_full10,
        )
    }

    /// The machine with no queue in it yet, for a reader that creates nothing.
    pub fn idle(limits: &crate::Limits) -> fast_gate_diag::Result<Self> {
        let probe = crate::Probe::configured();
        let mut machine = probe.read()?;
        if matches!(probe, crate::Probe::Live) {
            machine.busy_threads =
                crate::machine::busy_threads(std::time::Duration::from_millis(250))?;
        }
        Ok(Self {
            containment: Containment::selected(true),
            budget: limits.budget(&machine)?,
            machine,
            running: Vec::new(),
            waiting: Vec::new(),
            holds: Holds::default(),
            damaged: Vec::new(),
        })
    }
}

impl Queue {
    /// The queue as it stands. Nothing is written but the CPU sampler's readings.
    pub fn snapshot(&self) -> fast_gate_diag::Result<Snapshot> {
        let admission = self.store.admission()?;
        let mut scan = self.store.scan()?;
        let mut tickets = scan.tickets.clone();
        tickets.extend(scan.returned_tickets());
        self.store.sample_child_rooms(&mut scan, &tickets);
        let machine = self.measured(&admission, &mut scan)?;
        let served = self.store.served(&admission)?;
        drop(admission);
        let budget = crate::admit::budget(&self.limits, &machine, &scan.leases)?;
        let disk = crate::disk::ProbeSet::observe(
            scan.tickets
                .iter()
                .chain(scan.leases.iter().map(|live| &live.lease.ticket))
                .filter_map(|ticket| ticket.disk.as_ref()),
        );
        let mut plan = plan_observed(
            &self.limits,
            &machine,
            &scan,
            tickets.clone(),
            &served,
            &disk,
        )?;
        if let Some(d) = scan.damaged.iter().find(|d| d.blocks_plan()) {
            plan.wait_all(&Reason::Damaged { run: d.run.clone() });
        }
        let now = now_ms();
        let running: Vec<Running> = scan
            .charged_leases()
            .map(|l| running(&self.store, l, now, &disk, &scan.leases))
            .collect();
        let mut waiting: Vec<Waiting> = Vec::new();
        for (run, verdict) in &plan.entries {
            if let Some(t) = tickets.iter().find(|t| &t.run == run) {
                waiting.push(waiting_row(t, verdict, now));
            }
        }
        let stalled = Verdict::Waits {
            reason: Reason::Stalled,
            place: 0,
        };
        waiting.extend(scan.stalled.iter().map(|t| waiting_row(t, &stalled, now)));
        let ends = self.ends(&scan.leases);
        estimate_waits(&mut waiting, &ends);
        Ok(Snapshot {
            containment: Containment::selected(self.scopes),
            machine,
            budget,
            running,
            waiting,
            holds: scan.holds,
            damaged: scan.damaged,
        })
    }

    /// Each running lease's expected time left, from its target's recent wall times.
    fn ends(&self, leases: &[Live]) -> Vec<(Option<u64>, u32, u64)> {
        leases
            .iter()
            .filter(|live| crate::schedule::machine_charge(&live.lease.ticket, leases))
            .map(|l| {
                let who = &l.lease.ticket.who;
                let left = self
                    .store
                    .estimate(&who.project, &who.target, who.class)
                    .ok()
                    .flatten()
                    // A history that cannot be read leaves the time left unknown.
                    .map(|e| e.wall_ms.saturating_sub(l.age_ms));
                (left, l.lease.grant.threads, l.charged())
            })
            .collect()
    }
}

fn running(
    store: &crate::Store,
    l: &Live,
    now: u64,
    disk: &crate::disk::ProbeSet,
    leases: &[Live],
) -> Running {
    let t = &l.lease.ticket;
    Running {
        run: t.run.clone(),
        project: t.who.project.clone(),
        worktree: t.who.worktree.clone(),
        target: t.who.target.clone(),
        class: t.who.class,
        priority: t.who.priority,
        threads: l.lease.grant.threads,
        memory: l.lease.grant.memory,
        memory_now: l.memory_now,
        cpu_threads: l.cpu_threads,
        running_ms: now.saturating_sub(l.lease.grant.at_ms),
        pid: t.who.pid,
        holder_alive: procs::same_process(t.who.pid, t.who.pid_start),
        disk_start_block: disk
            .blockages(crate::disk::registered_policies(leases, &t.registration()))
            .as_ref()
            .map(reason_text),
        group_uncertainty: group_uncertainty(store, t)
            .unwrap_or_else(|why| Some(format!("its process group cannot be verified: {why}"))),
    }
}

fn group_uncertainty(
    store: &crate::Store,
    ticket: &crate::model::Ticket,
) -> Result<Option<String>, String> {
    use crate::machine::group;
    let Some(record) = store.launch_record(&ticket.run).map_err(|d| d.cause)? else {
        return Ok(None);
    };
    let Some((leader, start)) = record.group else {
        return Ok(None);
    };
    if procs::running(leader, start)? || record.presence() != crate::store::Presence::Present {
        return Ok(None);
    }
    if let Some(name) = record.ack {
        let command = crate::launch::acknowledged_process(store, &ticket.registration(), &name)?;
        let members = group::anchors(&store.dir("launch").join(&name))?;
        for anchor in command.into_iter().chain(members) {
            if group::anchor_alive(leader, anchor)? {
                return Ok(None);
            }
        }
    }
    Ok(Some(
        "its process group is populated but no recorded member still identifies it".into(),
    ))
}

fn waiting_row(t: &crate::model::Ticket, verdict: &Verdict, now: u64) -> Waiting {
    let (place, reason) = match verdict {
        Verdict::Waits { reason, place } => (*place, Some(reason.clone())),
        Verdict::Granted { .. } => (0, None),
    };
    let held = match &reason {
        Some(Reason::Held { by }) => Some(*by),
        _ => None,
    };
    Waiting {
        run: t.run.clone(),
        project: t.who.project.clone(),
        worktree: t.who.worktree.clone(),
        target: t.who.target.clone(),
        class: t.who.class,
        priority: t.who.priority,
        threads_min: t.ask.threads_min,
        threads_max: t.ask.threads_max,
        memory: t.ask.memory,
        waited_ms: now.saturating_sub(t.asked_at_ms),
        place,
        held,
        why: reason
            .as_ref()
            .map_or_else(|| "it starts at its next check".to_owned(), reason_text),
        reason,
        estimate_ms: None,
    }
}

/// For each run that waits for threads or memory, the time until enough running leases end to
/// make room for it and every run ahead of it. Unknown when a lease it needs has no history.
fn estimate_waits(waiting: &mut [Waiting], ends: &[(Option<u64>, u32, u64)]) {
    let mut ends: Vec<_> = ends.to_vec();
    ends.sort_by_key(|(left, ..)| left.unwrap_or(u64::MAX));
    let (mut ahead_t, mut ahead_m) = (0u64, 0u64);
    for w in waiting.iter_mut().filter(|w| w.place > 0) {
        let deficit = match &w.reason {
            Some(Reason::Threads { need, free }) => Some((u64::from(need - free.min(need)), 0)),
            Some(Reason::Memory { need, free }) => Some((0, need.saturating_sub(*free))),
            Some(Reason::Floor {
                available,
                floor,
                need,
                ..
            }) => Some((0, (need + floor).saturating_sub(*available))),
            _ => None,
        };
        if let Some((t, m)) = deficit {
            w.estimate_ms = time_to_free(&ends, t + ahead_t, m + ahead_m);
        }
        ahead_t += u64::from(w.threads_min);
        ahead_m += w.memory;
    }
}

/// When leases ending in order free `threads` and `memory`.
fn time_to_free(ends: &[(Option<u64>, u32, u64)], threads: u64, memory: u64) -> Option<u64> {
    let (mut t, mut m) = (0u64, 0u64);
    if threads == 0 && memory == 0 {
        return Some(0);
    }
    for (left, lt, lm) in ends {
        t += u64::from(*lt);
        m += lm;
        if t >= threads && m >= memory {
            return *left;
        }
    }
    None
}

/// Why a run waits, in one line.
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
            "it is held; `fast-gate queue release` lets it start".into()
        }
        Reason::Held {
            by: HoldBy::Project,
        } => "its project is held; `fast-gate queue release --project` lets it start".into(),
        Reason::Pressure { full10 } => format!(
            "memory pressure is {full10:.1}%, and nothing starts at {:.0}% or more",
            crate::schedule::PRESSURE_STOP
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
             `fast-gate queue cancel {run}` ends it"
        ),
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
            "it needs {} and {} of fast-gate's budget is free",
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
        Reason::Cgroup { dir, need, room } => format!(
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

#[cfg(test)]
mod tests {
    use super::*;

    fn row(run: &str, reason: Reason) -> Waiting {
        Waiting {
            run: RunId::new(run).expect("id"),
            project: "p".into(),
            worktree: PathBuf::from("/w"),
            target: "t".into(),
            class: Class::Suite,
            priority: Priority::Normal,
            threads_min: 1,
            threads_max: 1,
            memory: 1,
            waited_ms: 0,
            place: 1,
            held: None,
            why: String::new(),
            reason: Some(reason),
            estimate_ms: None,
        }
    }

    #[test]
    fn only_a_wait_for_room_every_run_shares_gets_an_estimate() {
        let ends = [(Some(5_000), 4, 0)];
        let mut rows = [
            row("shared", Reason::Threads { need: 1, free: 0 }),
            row("own", Reason::ShareThreads { need: 1, free: 0 }),
        ];
        estimate_waits(&mut rows, &ends);
        assert_eq!(rows[0].estimate_ms, Some(5_000));
        assert_eq!(
            rows[1].estimate_ms, None,
            "another project's end frees no share of this one"
        );
    }
}
