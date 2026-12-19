//! What keeps a tracked tree in view while it runs: fork events and a scan once a second find its
//! members, each new member goes into the ledger before the next sample, and every sample sums the
//! members' footprints for the policer. The owner calls [`Watch::tick`] often; a session's unit
//! runs it on a thread of its own.

use super::census::{self, Leader};
use super::ledger::Ledger;
use super::policer::{Policer, PolicerEvent, Sample, Victim};
use super::source::{Proc, ProcSource, Read};
use super::stop::{self, Signals};
use super::tracker::Tracker;
use super::{SAMPLE_EVERY, SCAN_EVERY};
use crate::isolation::handle::Census;
use crate::isolation::stop::StopStep;
use fastgate_base::process::Identity;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// A member's fork or exit, as the platform reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub pid: u32,
    pub forked: bool,
}

/// Fork and exit events for chosen processes, where the platform sends them.
pub trait ForkEvents: Send {
    /// Starts watching `pid`. A process already gone is no error.
    fn watch(&mut self, pid: u32) -> Result<(), String>;
    /// The events that arrived since the last call, without waiting.
    fn drain(&mut self) -> Result<Vec<Event>, String>;
    /// Blocks until an event arrives or `wait` elapses. Backends without blocking events return
    /// `None` so callers can fall back to a bounded wait.
    fn wait(&mut self, _wait: Duration) -> Result<Vec<Event>, String> {
        Err("blocking fork events are unavailable".into())
    }
}

/// What the policer did to the tree, for its report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicedKill {
    pub sampled: u64,
    pub budget: u64,
    /// When the sample over the budget was taken.
    pub at: Instant,
}

/// One tracked tree in view.
pub struct Watch {
    source: Box<dyn ProcSource + Send>,
    signals: Box<dyn Signals + Send>,
    events: Option<Box<dyn ForkEvents>>,
    tracker: Tracker,
    ledger: Option<Ledger>,
    budget: Option<u64>,
    policer: Policer,
    next_scan: Instant,
    next_sample: Instant,
    peak: Option<u64>,
    policed: Option<PolicedKill>,
    /// The first trouble seen while tracking, which leaves the tree's census in doubt.
    trouble: Option<String>,
}

impl Watch {
    pub fn new(
        source: Box<dyn ProcSource + Send>,
        signals: Box<dyn Signals + Send>,
        events: Option<Box<dyn ForkEvents>>,
        tracker: Tracker,
    ) -> Self {
        let now = Instant::now();
        Self {
            source,
            signals,
            events,
            tracker,
            ledger: None,
            budget: None,
            policer: Policer::Watching,
            // The first tick scans at once, so members that are already there are found.
            next_scan: now,
            next_sample: now,
            peak: None,
            policed: None,
            trouble: None,
        }
    }

    /// Polices the tree's summed footprint against `budget`.
    pub fn police(&mut self, budget: Option<u64>) {
        self.budget = budget;
    }

    /// Writes every member into `ledger`, now and whenever a new one is seen.
    pub fn keep_ledger(&mut self, ledger: Ledger) -> Result<(), String> {
        ledger.write(self.tracker.members())?;
        self.ledger = Some(ledger);
        Ok(())
    }

    pub fn tracker(&self) -> &Tracker {
        &self.tracker
    }

    pub fn source(&self) -> &dyn ProcSource {
        self.source.as_ref()
    }

    /// Records a process group the tree started, with its leader, before it runs any work.
    pub fn add_group(&mut self, leader: &Proc) -> Result<(), String> {
        self.tracker.add_group(leader);
        self.follow(std::slice::from_ref(leader));
        self.write()
    }

    /// Follows the tree: drains fork events, scans when a scan is due, writes new members to the
    /// ledger, and samples when a sample is due. A sample over the budget stops its victim hard.
    pub fn tick(&mut self, now: Instant) {
        self.drain();
        if now >= self.next_scan {
            self.next_scan = now + SCAN_EVERY;
            match self.tracker.scan(self.source.as_ref()) {
                Ok(found) => self.follow(&found),
                Err(why) => self.note(why),
            }
        }
        if let Err(why) = self.write() {
            self.note(why);
        }
        if now >= self.next_sample {
            self.next_sample = now + SAMPLE_EVERY;
            self.sample(now);
        }
    }

    /// Whether the tree holds a process, with `leader` the group leader this process holds.
    pub fn census(&mut self, leader: Leader) -> Census {
        self.drain();
        let before: BTreeMap<u32, Identity> = self
            .tracker
            .unended()
            .into_iter()
            .map(|member| (member.pid, member))
            .collect();
        let census = census::census(&mut self.tracker, self.source.as_ref(), leader);
        let added: Vec<u32> = self
            .tracker
            .unended()
            .into_iter()
            .filter(|member| before.get(&member.pid) != Some(member))
            .map(|member| member.pid)
            .collect();
        self.follow_pids(&added);
        if let Err(why) = self.write() {
            return Census::Unreadable(why);
        }
        census
    }

    /// Registers every live tracked member not yet in `watched` on the event source. Returns
    /// `true` when at least one new identity was registered (so callers must recount before
    /// blocking). Drops a broken event source explicitly and returns `false`.
    pub fn sync_watches(&mut self, watched: &mut BTreeMap<u32, Identity>) -> bool {
        let Some(events) = self.events.as_mut() else {
            return false;
        };
        let mut added = false;
        for member in self.tracker.unended() {
            if watched.get(&member.pid) == Some(&member) {
                continue;
            }
            if let Err(why) = events.watch(member.pid) {
                self.note(why);
                self.events = None;
                return false;
            }
            watched.insert(member.pid, member);
            added = true;
        }
        added
    }

    /// Waits on the platform's event source up to `wait` for a member to fork or exit, returning
    /// `true` when an event wait ran or `false` when no event source is available. Drops a broken
    /// event source explicitly so later rounds know it is gone.
    pub fn wait_event(&mut self, wait: Duration) -> bool {
        let Some(events) = self.events.as_mut() else {
            return false;
        };
        match events.wait(wait) {
            Ok(received) => {
                self.handle_events(received);
                true
            }
            Err(why) => {
                self.note(why);
                self.events = None;
                false
            }
        }
    }

    /// Sends one step of a stop to the whole tree. A polite step scans first, so it reaches every
    /// member there is; a hard step scans between its freeze and its kill.
    pub fn stop(&mut self, step: StopStep) -> Result<(), String> {
        self.drain();
        let out = match step {
            StopStep::Polite => match self.tracker.scan(self.source.as_ref()) {
                Ok(found) => {
                    self.follow(&found);
                    stop::polite(&self.tracker, self.source.as_ref(), self.signals.as_ref())
                }
                Err(why) => {
                    let sent =
                        stop::polite(&self.tracker, self.source.as_ref(), self.signals.as_ref());
                    sent.and(Err(why))
                }
            },
            StopStep::Hard => stop::hard(
                &mut self.tracker,
                self.source.as_ref(),
                self.signals.as_ref(),
            ),
        };
        let written = self.write();
        out.and(written)
    }

    /// The largest summed footprint sampled, a lower bound of the true peak.
    pub fn peak(&self) -> Option<u64> {
        self.peak
    }

    /// The policer's kill, when it killed.
    pub fn policed(&self) -> Option<PolicedKill> {
        self.policed
    }

    pub fn escaped(&self) -> u32 {
        self.tracker.escaped()
    }

    /// Ends the policing, as the lease ends.
    pub fn end(&mut self) {
        self.policer = Policer::Done;
    }

    fn note(&mut self, why: String) {
        self.trouble.get_or_insert(why);
    }

    /// The first trouble seen while tracking.
    pub fn trouble(&self) -> Option<&str> {
        self.trouble.as_deref()
    }

    fn drain(&mut self) {
        let Some(events) = self.events.as_mut() else {
            return;
        };
        let drained = match events.drain() {
            Ok(drained) => drained,
            Err(why) => return self.note(why),
        };
        self.handle_events(drained);
    }

    fn handle_events(&mut self, events: Vec<Event>) {
        for event in events.into_iter().filter(|event| event.forked) {
            match self.tracker.forked(self.source.as_ref(), event.pid) {
                Ok(found) => self.follow(&found),
                Err(why) => self.note(why),
            }
        }
    }

    /// Watches the fork events of new members.
    fn follow(&mut self, found: &[Proc]) {
        let pids: Vec<u32> = found.iter().map(|proc| proc.identity.pid).collect();
        self.follow_pids(&pids);
    }

    fn follow_pids(&mut self, pids: &[u32]) {
        let Some(events) = self.events.as_mut() else {
            return;
        };
        let mut trouble = None;
        for &pid in pids {
            if let Err(why) = events.watch(pid) {
                trouble.get_or_insert(why);
            }
        }
        if let Some(why) = trouble {
            self.note(why);
            self.events = None;
        }
    }

    fn write(&mut self) -> Result<(), String> {
        let Some(ledger) = &self.ledger else {
            return Ok(());
        };
        match self.tracker.unwritten() {
            Some(members) => ledger.write(members),
            None => Ok(()),
        }
    }

    /// Sums the live members' footprints, by group and in all, and moves the policer.
    fn sample(&mut self, now: Instant) {
        let groups: Vec<u32> = self.tracker.groups().iter().copied().collect();
        let mut by_group = BTreeMap::<u32, u64>::new();
        let mut total = 0u64;
        let mut read = false;
        for member in self.tracker.unended() {
            let Read::Live(proc) = self.source.read(member.pid) else {
                continue;
            };
            if proc.identity != member {
                continue;
            }
            let Ok(footprint) = self.source.footprint(member.pid) else {
                continue;
            };
            read = true;
            total = total.saturating_add(footprint);
            *by_group.entry(proc.group).or_default() += footprint;
        }
        if !read {
            return;
        }
        self.peak = self.peak.max(Some(total));
        let Some(budget) = self.budget else {
            return;
        };
        let targets: Vec<Option<u64>> = groups.iter().map(|g| by_group.get(g).copied()).collect();
        let sample = Sample {
            at: now,
            budget,
            total,
            targets: &targets,
        };
        let event = match self.policer {
            Policer::Killing { victim, .. } if retired(victim, &targets) => {
                PolicerEvent::VictimRetired(sample)
            }
            _ => PolicerEvent::Sample(sample),
        };
        let Ok(next) = self.policer.advance(event) else {
            return;
        };
        self.policer = next;
        if let Policer::Over {
            at,
            victim,
            sampled,
        } = next
        {
            self.policed.get_or_insert(PolicedKill {
                sampled,
                budget,
                at,
            });
            if let Err(why) = self.kill(victim, &groups) {
                self.note(why);
            }
            if let Ok(next) = self.policer.advance(PolicerEvent::StopSent) {
                self.policer = next;
            }
        }
    }

    /// Stops the policer's victim hard: its group, or the whole tree.
    fn kill(&mut self, victim: Victim, groups: &[u32]) -> Result<(), String> {
        match victim {
            Victim::Target(index) if groups.len() > 1 => {
                let group = groups[index];
                self.signals.group(group, stop::Sig::Stop)?;
                self.signals.group(group, stop::Sig::Kill)
            }
            Victim::Target(_) | Victim::Lease => self.stop(StopStep::Hard),
        }
    }
}

/// Whether the victim's unit no longer holds any sampled member.
fn retired(victim: Victim, targets: &[Option<u64>]) -> bool {
    match victim {
        Victim::Target(index) => targets.get(index).copied().flatten().is_none(),
        Victim::Lease => targets.iter().all(Option::is_none),
    }
}

#[cfg(test)]
mod tests;
