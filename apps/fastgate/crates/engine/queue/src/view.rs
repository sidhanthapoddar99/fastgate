//! What `fastgate queue` shows: what runs, what waits and why, read without changing anything.

use crate::admit::Queue;
#[cfg(target_os = "linux")]
use crate::admit::plan_observed;
#[cfg(target_os = "linux")]
use crate::machine::procs;
use crate::store::{CpuWindow, Damaged};
use fastgate_base::RunId;
use fastgate_base::time::now_ms;
use fastgate_schedule::model::Machine;
use fastgate_schedule::model::{Budget, Class, Priority, Ticket};
use fastgate_schedule::reason::reason_text;
use fastgate_schedule::schedule::{Live, Plan, Reason, Verdict};
use serde::Serialize;
use std::path::PathBuf;

mod holds;

/// The whole queue now.
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub containment: Containment,
    pub machine: Machine,
    pub budget: Budget,
    pub running: Vec<Running>,
    pub waiting: Vec<Waiting>,
    /// Live entries that cannot be read. A damaged lease holds every waiting run.
    pub damaged: Vec<Damaged>,
}

/// The backend a new run would use on this host, as `fastgate queue` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Containment {
    Systemd,
    ProcessGroup,
    JobObject,
    Session,
}

impl Containment {
    /// The name of the backend of `kind`.
    pub const fn of(kind: fastgate_exec::capabilities::Kind) -> Self {
        use fastgate_exec::capabilities::Kind;
        match kind {
            Kind::Systemd => Self::Systemd,
            Kind::Group => Self::ProcessGroup,
            Kind::Job => Self::JobObject,
            Kind::Darwin => Self::Session,
        }
    }

    /// The backend a new run would use: on Linux a systemd slice when the queue uses scopes and a
    /// user manager can make them, else a process group; elsewhere what the host declares.
    #[cfg(target_os = "linux")]
    fn selected(scopes: bool) -> Self {
        if scopes && crate::scope::available() {
            Self::Systemd
        } else {
            Self::ProcessGroup
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn selected(scopes: bool) -> Self {
        Self::of(fastgate_exec::isolation::host::declared(scopes).backend)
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
    /// Whether admission charges its grant to the machine. A run inside a live parent's grant is
    /// not charged again, so a total of held threads leaves it out. It is not in the queue's JSON.
    #[serde(skip)]
    pub machine_charge: bool,
    /// The project of the live run whose grant holds it, exactly when it is not charged. Its use
    /// is measured inside that run's slice. It is not in the queue's JSON.
    #[serde(skip)]
    pub parent_project: Option<String>,
    /// A claim, such as on a run's outputs: no threads, memory or slice of its own, because the
    /// run it is part of counts its use. It is not in the queue's JSON.
    #[serde(skip)]
    pub claim: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_uncertainty: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_start_block: Option<String>,
}

impl Running {
    fn from_live(live: &Live, now: u64, holder_alive: bool) -> Self {
        let ticket = &live.lease.ticket;
        Self {
            run: ticket.run.clone(),
            project: ticket.who.project.clone(),
            worktree: ticket.who.worktree.clone(),
            target: ticket.who.target.clone(),
            class: ticket.who.class,
            priority: ticket.who.priority,
            threads: live.lease.grant.threads,
            memory: live.lease.grant.memory,
            memory_now: live.memory_now,
            cpu_threads: live.cpu_threads,
            running_ms: now.saturating_sub(live.lease.grant.at_ms),
            pid: ticket.who.pid,
            holder_alive,
            machine_charge: true,
            parent_project: None,
            claim: false,
            disk_start_block: None,
            group_uncertainty: None,
        }
    }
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
    /// From 1 in the runnable plan. Zero means there is no place in that plan.
    pub place: usize,
    /// Why it waits; `None` when the plan would start it at its next check.
    pub reason: Option<Reason>,
    pub why: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_ms: Option<u64>,
    /// Earlier waiting or offered runs in the plan.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ahead: Vec<RunId>,
    /// Live grants relevant to the resource being reported.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub holding: Vec<RunId>,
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
    pub fn idle(limits: &fastgate_schedule::Limits) -> fastgate_diag::Result<Self> {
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
            damaged: Vec::new(),
        })
    }
}

#[cfg(target_os = "linux")]
impl Queue {
    /// The queue as it stands. Nothing is written but the CPU sampler's readings.
    pub fn snapshot(&self) -> fastgate_diag::Result<Snapshot> {
        let admission = self.store.admission()?;
        let mut scan = self.store.scan()?;
        let tickets = self.tickets(&mut scan);
        let machine = self.measured(&admission, &mut scan)?;
        drop(admission);
        let disk = crate::disk::ProbeReader::default();
        self.view(scan, tickets, machine, &disk)
    }

    /// The queue as it stands, read without the admission lock and without writing anything, for
    /// a view that refreshes often: a run never waits on it. Entries are locked before they are
    /// renamed into place, so the scan sees each entry whole.
    /// The CPU is measured against `window`, this reader's own last reading, and the disks are
    /// probed through `disk`, the reader's own pool, kept between looks.
    pub fn glimpse(
        &self,
        window: &mut CpuWindow,
        disk: &crate::DiskProbes,
    ) -> fastgate_diag::Result<Snapshot> {
        let mut scan = self.store.scan()?;
        let tickets = self.tickets(&mut scan);
        let mut machine = self.machine()?;
        if matches!(self.probe, crate::Probe::Live) {
            machine.busy_threads = window.sample(&mut scan.leases)?;
        }
        self.view(scan, tickets, machine, disk.reader())
    }

    /// The waiting tickets, with the ones handed back to a parent, and their rooms sampled.
    fn tickets(&self, scan: &mut crate::store::Scan) -> Vec<fastgate_schedule::model::Ticket> {
        let mut tickets = scan.tickets.clone();
        tickets.extend(scan.returned_tickets());
        self.store.sample_child_rooms(scan, &tickets);
        tickets
    }

    fn view(
        &self,
        scan: crate::store::Scan,
        tickets: Vec<fastgate_schedule::model::Ticket>,
        machine: Machine,
        disk: &crate::disk::ProbeReader,
    ) -> fastgate_diag::Result<Snapshot> {
        let budget = crate::admit::budget(&self.limits, &machine, &scan.leases)?;
        let disk = disk.observe(
            scan.tickets
                .iter()
                .chain(scan.leases.iter().map(|live| &live.lease.ticket))
                .filter_map(|ticket| ticket.disk.as_ref()),
        );
        let mut plan = plan_observed(&self.limits, &machine, &scan, tickets.clone(), &disk)?;
        if let Some(d) = scan.damaged.iter().find(|d| d.blocks_plan()) {
            plan.wait_all(&Reason::Damaged { run: d.run.clone() });
        }
        let now = now_ms();
        let running: Vec<Running> = scan
            .charged_leases()
            .map(|l| running(&self.store, l, now, &disk, &scan.leases))
            .collect();
        let mut waiting = planned_waiting(
            &plan,
            |run| tickets.iter().find(|ticket| &ticket.run == run),
            &scan.leases,
            now,
        );
        let stalled = Verdict::Waits {
            reason: Reason::Stalled,
            place: 0,
        };
        waiting.extend(scan.stalled.iter().map(|t| waiting_row(t, &stalled, now)));
        add_ahead(&mut waiting);
        let ends = self.ends(&scan.leases);
        estimate_waits(&mut waiting, &ends);
        Ok(Snapshot {
            containment: Containment::selected(self.scopes),
            machine,
            budget,
            running,
            waiting,
            damaged: scan.damaged,
        })
    }

    /// Each running lease's expected time left, from its target's recent wall times.
    fn ends(&self, leases: &[Live]) -> Vec<(Option<u64>, u32, u64)> {
        leases
            .iter()
            .filter(|live| fastgate_schedule::schedule::machine_charge(&live.lease.ticket, leases))
            .map(|l| {
                let who = &l.lease.ticket.who;
                let expected = l.lease.ticket.expected_ms.or_else(|| {
                    self.store
                        .estimate(&who.project, &who.target, who.class)
                        .ok()
                        .flatten()
                        .map(|e| e.wall_ms)
                });
                let left = expected.map(|wall_ms| wall_ms.saturating_sub(l.age_ms));
                (left, l.lease.grant.threads, l.charged())
            })
            .collect()
    }
}

#[cfg(target_os = "linux")]
fn running(
    store: &crate::Store,
    l: &Live,
    now: u64,
    disk: &crate::disk::ProbeSet,
    leases: &[Live],
) -> Running {
    let t = &l.lease.ticket;
    let parent = fastgate_schedule::schedule::holding_parent(t, leases);
    let holder_alive = procs::same_process(t.who.pid, t.who.pid_start);
    Running {
        machine_charge: parent.is_none(),
        parent_project: parent.map(|p| p.lease.ticket.who.project.clone()),
        claim: t.ask.claims_only(),
        disk_start_block: disk
            .blockages(crate::disk::registered_policies(leases, &t.registration()))
            .as_ref()
            .map(reason_text),
        group_uncertainty: group_uncertainty(store, t)
            .unwrap_or_else(|why| Some(format!("its process group cannot be verified: {why}"))),
        ..Running::from_live(l, now, holder_alive)
    }
}

#[cfg(target_os = "linux")]
fn group_uncertainty(
    store: &crate::Store,
    ticket: &fastgate_schedule::model::Ticket,
) -> Result<Option<String>, String> {
    use crate::machine::witness;
    use fastgate_exec::isolation::group::members as group;
    let Some(record) = store.launch_record(&ticket.run).map_err(|d| d.cause)? else {
        return Ok(None);
    };
    let Some((leader, start)) = record.group else {
        return Ok(None);
    };
    if procs::running(leader, start)?
        || store.launch_presence(&record) != crate::store::Presence::Present
    {
        return Ok(None);
    }
    if let Some(name) = record.ack {
        let command = crate::launch::acknowledged_process(store, &ticket.registration(), &name)?;
        let members = witness::anchors(&store.dir("launch").join(&name))?;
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

fn planned_waiting<'a>(
    plan: &Plan,
    ticket_for: impl Fn(&RunId) -> Option<&'a Ticket>,
    live: &[Live],
    now: u64,
) -> Vec<Waiting> {
    plan.entries
        .iter()
        .filter_map(|(run, verdict)| {
            let ticket = ticket_for(run)?;
            let mut row = waiting_row(ticket, verdict, now);
            if let Some(reason) = &row.reason {
                row.holding = holds::holding(ticket, reason, live);
            }
            Some(row)
        })
        .collect()
}

fn waiting_row(t: &Ticket, verdict: &Verdict, now: u64) -> Waiting {
    let (place, reason) = match verdict {
        Verdict::Waits { reason, place } => (*place, Some(reason.clone())),
        Verdict::Granted { .. } => (0, None),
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
        why: reason
            .as_ref()
            .map_or_else(|| "it starts at its next check".to_owned(), reason_text),
        reason,
        expected_ms: t.expected_ms,
        ahead: Vec::new(),
        holding: Vec::new(),
        estimate_ms: None,
    }
}

fn add_ahead(waiting: &mut [Waiting]) {
    let mut earlier = Vec::new();
    for row in waiting {
        if row.place > 0 {
            row.ahead.clone_from(&earlier);
        }
        if row.place > 0 || row.reason.is_none() {
            earlier.push(row.run.clone());
        }
    }
}

/// For each run that waits for threads or memory, the time until enough running leases end to
/// make room for it and every run ahead of it. Unknown when a lease it needs has no history.
#[cfg(target_os = "linux")]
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
#[cfg(target_os = "linux")]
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

#[cfg(all(test, target_os = "linux"))]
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
            why: String::new(),
            reason: Some(reason),
            expected_ms: None,
            ahead: Vec::new(),
            holding: Vec::new(),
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

    #[test]
    fn an_offered_grant_is_still_ahead_until_its_lease_is_live() {
        let mut offered = row("offered", Reason::Threads { need: 1, free: 0 });
        offered.place = 0;
        offered.reason = None;
        let mut rows = [offered, row("next", Reason::Threads { need: 1, free: 0 })];
        add_ahead(&mut rows);
        assert_eq!(rows[1].ahead, vec![RunId::new("offered").unwrap()]);
    }
}

#[cfg(not(target_os = "linux"))]
impl Queue {
    pub fn snapshot(&self) -> fastgate_diag::Result<Snapshot> {
        self.portable_snapshot(None)
    }

    pub fn glimpse(
        &self,
        window: &mut CpuWindow,
        _: &crate::disk::DiskProbes,
    ) -> fastgate_diag::Result<Snapshot> {
        self.portable_snapshot(Some(window))
    }

    fn portable_snapshot(&self, window: Option<&mut CpuWindow>) -> fastgate_diag::Result<Snapshot> {
        let mut machine = self.machine()?;
        if let Some(window) = window
            && matches!(self.probe, crate::Probe::Live)
        {
            machine.busy_threads = window.machine()?;
        }
        let scan = self.store.scan(false)?;
        let plan = self.plan(&machine, &scan)?;
        let at = now_ms();
        let running = scan
            .leases
            .iter()
            .map(|live| self.portable_running(live, at))
            .collect::<fastgate_diag::Result<_>>()?;
        let tickets: std::collections::BTreeMap<_, _> = scan
            .tickets
            .iter()
            .map(|ticket| (&ticket.run, ticket))
            .collect();
        let mut waiting = planned_waiting(&plan, |run| tickets.get(run).copied(), &scan.leases, at);
        add_ahead(&mut waiting);
        Ok(Snapshot {
            containment: Containment::selected(false),
            budget: self.limits.budget(&machine)?,
            machine,
            running,
            waiting,
            damaged: scan.damaged,
        })
    }

    fn portable_running(&self, live: &Live, now: u64) -> fastgate_diag::Result<Running> {
        let ticket = &live.lease.ticket;
        let holder_alive = self.store.owner_alive(&ticket.run)?;
        Ok(Running {
            group_uncertainty: (!holder_alive)
                .then(|| "the supervisor ended without a retirement proof".to_owned()),
            disk_start_block: ticket
                .disk
                .as_ref()
                .and_then(crate::disk::blocked)
                .as_ref()
                .map(reason_text),
            ..Running::from_live(live, now, holder_alive)
        })
    }
}
