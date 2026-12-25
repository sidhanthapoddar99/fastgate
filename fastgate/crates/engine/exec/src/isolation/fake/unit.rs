//! A fake backend's unit: real processes, each tagged with the units it belongs to, in groups of
//! their own below this process, which reaps them as their subreaper. The profile decides what
//! the unit declares, gets back, can stop politely and proves; the faults bend it on purpose.

use super::keeper::{self, Keeper, OwnerEnd};
use super::log::{self, Call};
use super::profile::{Driver, Fault, Profile};
use super::scan::{self, Member, TAG};
use super::state;
use crate::capabilities::{Applied, CapEvent, Escape, Evidence, OwnerDeath, Proof};
use crate::isolation::handle::{Census, Handle, Membership, Presence, Swept};
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::stop::{StopSent, StopStep};
use crate::isolation::unit::{Claim, CreateFault};
use fastgate_base::process::Identity;
use fastgate_base::process::linux::signal_pinned;
use fastgate_base::sync::lock;
use rustix::process::Signal;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// What a unit learned while its work ran.
#[derive(Debug, Default)]
struct Seen {
    cap: Option<CapEvent>,
    escaped: BTreeSet<(u32, u64)>,
}

pub(crate) struct FakeUnit {
    driver: Driver,
    id: u64,
    tag: String,
    asked_memory: Option<u64>,
    seen: Mutex<Seen>,
    owner: Option<OwnerEnd>,
    keeper: Option<Keeper>,
    /// Whether the unit's maker heard no reply, so its folder outlives it.
    lost: bool,
}

pub(super) fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    (u64::from(std::process::id()) << 24) | (NEXT.fetch_add(1, Ordering::Relaxed) & 0xff_ffff)
}

/// Makes a unit, inside `parent` when given, and records its name before returning it. A unit
/// with no parent nests in the fake unit this process runs in, if any, so a lease made by a
/// process that runs inside another unit keeps that unit's chain.
pub(crate) fn create(
    driver: &Driver,
    parent: Option<&FakeUnit>,
    spec: &UnitSpec,
    record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
) -> Result<(FakeUnit, Applied), CreateFault> {
    let id = next_id();
    log::push(Call::Create(id));
    if driver.shows(Fault::RefuseCreate) {
        return Err(CreateFault::Unsubmitted(
            "fake: making the unit was refused".into(),
        ));
    }
    if parent.is_none() && spec.name.level != Level::Lease {
        return Err(CreateFault::Unsubmitted(
            "a target, part or case unit needs the unit it nests in".into(),
        ));
    }
    if let Some(refused) = driver.refusal(parent.is_some(), spec) {
        return Err(refused);
    }
    if parent.is_none() {
        crate::isolation::group::tree::become_subreaper().map_err(CreateFault::Unsubmitted)?;
    }
    let handle = Handle::Fake { id };
    record(&Claim::Handle(&handle)).map_err(CreateFault::Unsubmitted)?;
    log::push(Call::Record(id));
    let unmade = |what: &str, e: std::io::Error| {
        CreateFault::Unsubmitted(format!("fake: the unit's {what}: {e}"))
    };
    let dir = state::make(id).map_err(|e| unmade("folder could not be made", e))?;
    let mut unit = FakeUnit {
        driver: driver.clone(),
        id,
        tag: format!(
            "{}/{id}",
            parent.map_or_else(enclosing_tag, |p| p.tag.clone())
        ),
        asked_memory: spec.memory,
        seen: Mutex::default(),
        owner: None,
        keeper: None,
        lost: false,
    };
    state::write_chain(id, &unit.tag).map_err(|e| unmade("tag could not be written", e))?;
    driver
        .report(id, spec)
        .map_err(|e| unmade("limits could not be set", e))?;
    if driver.profile() == Profile::Windows {
        let ledger = state::ledger_path(id).map_err(|e| unmade("ledger", e))?;
        let keeper = Keeper::start(id, &ledger).map_err(|e| unmade("keeper did not start", e))?;
        unit.owner = Some(keeper.owner());
        unit.keeper = Some(keeper);
    }
    if driver.shows(Fault::LostCreateReply) {
        unit.lost = true;
        state::mark_lost(id).map_err(|e| unmade("lost reply could not be marked", e))?;
        return Err(CreateFault::Uncertain(
            "fake: the unit was made, but the reply to its maker was lost".into(),
        ));
    }
    let applied = driver.read_back(spec, &dir);
    Ok((unit, applied))
}

/// The tag of the fake unit this process runs in, or none outside one.
fn enclosing_tag() -> String {
    std::env::var(TAG).unwrap_or_default()
}

/// The fake unit this process runs in: the innermost its tag names.
#[cfg(test)]
pub(crate) fn current() -> Option<u64> {
    scan::chain(&enclosing_tag()).last().copied()
}

impl Drop for FakeUnit {
    /// Ends the unit's keeper, which kills what the unit still holds, then removes the unit's
    /// folder. A unit whose maker heard no reply keeps its folder, so a prober in any process
    /// still finds it; a maker that dies without dropping its unit leaves the folder too.
    fn drop(&mut self) {
        drop(self.keeper.take());
        if !self.lost {
            state::remove(self.id);
        }
    }
}

impl FakeUnit {
    pub(crate) fn handle(&self) -> Handle {
        Handle::Fake { id: self.id }
    }

    pub(crate) fn profile(&self) -> Profile {
        self.driver.profile()
    }

    /// The unit's number, which its call log is kept under.
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// What the backend this fake imitates declares.
    pub(crate) fn driver(&self) -> &Driver {
        &self.driver
    }

    /// The variable that names this unit, which every process it holds carries.
    pub(crate) fn tag(&self) -> (String, String) {
        (TAG.to_owned(), self.tag.clone())
    }

    /// Notes producer `pid`, started by a home, in the ledgers of this unit and every unit
    /// around it, so a census still finds it once it clears its environment.
    pub(crate) fn placed(&self, pid: u32) -> std::io::Result<()> {
        log::push(Call::ProducerStart(self.id));
        let who = Identity::of(pid)?
            .ok_or_else(|| std::io::Error::other("the producer ended before it was named"))?;
        if let fastgate_base::process::Birth::LinuxTicks { ticks, .. } = who.birth {
            state::record(&scan::chain(&self.tag), &[(pid, ticks)]).map_err(|e| {
                std::io::Error::other(format!("fake: the unit's ledger could not be written: {e}"))
            })?;
        }
        Ok(())
    }

    /// Notes that a producer's work was let run, and shows the faults that act on running work.
    pub(crate) fn released(&self) {
        log::push(Call::Release(self.id));
        let budget = self.asked_memory.unwrap_or(0);
        if self.driver.shows(Fault::CapKill) {
            let count = self.kill_members().max(1);
            self.note_cap(CapEvent::KernelKill { count });
        }
        if self.driver.shows(Fault::PolicedOver) {
            self.kill_members();
            let sampled = budget.saturating_add(1);
            self.note_cap(CapEvent::Policed { sampled, budget });
        }
        if self.driver.shows(Fault::CapReached) {
            self.note_cap(CapEvent::ReachedDuring { bytes: budget });
        }
        if self.driver.shows(Fault::SupervisorCrash)
            && let Some(owner) = &self.owner
        {
            keeper::cut(owner);
        }
    }

    fn note_cap(&self, event: CapEvent) {
        lock(&self.seen).cap = Some(event);
    }

    /// Kills every process of the unit, and says how many there were.
    fn kill_members(&self) -> u64 {
        let found = scan::members(self.id).unwrap_or_default();
        let _ = crate::isolation::group::members::signal_descendants(
            found.keys().copied(),
            Signal::KILL,
        );
        found.len() as u64
    }

    /// Whether the unit holds a process.
    pub(crate) fn census(&self) -> Census {
        if self.driver.shows(Fault::RetireUnknown) {
            return Census::Unreadable("fake: the unit's census could not be read".into());
        }
        match self.members() {
            Ok(found) if found.is_empty() => Census::Empty(self.driver.declared().retirement),
            Ok(found) => Census::Populated {
                members: u32::try_from(found.len()).ok(),
            },
            Err(why) => Census::Unreadable(why),
        }
    }

    /// The unit's processes now, noting each one that left this process's session.
    fn members(&self) -> Result<BTreeMap<u32, Member>, String> {
        let found = scan::members(self.id)?;
        if self.driver.declared().escape == Escape::SetsidPossible {
            let session = rustix::process::getsid(None)
                .map_err(|e| format!("this process's session cannot be read: {e}"))?
                .as_raw_nonzero()
                .get();
            let mut seen = lock(&self.seen);
            for (&pid, member) in &found {
                if member.session != session {
                    seen.escaped.insert((pid, member.started));
                }
            }
        }
        Ok(found)
    }

    /// Sends `step` to every process of the unit, unless the profile has no polite stop.
    pub(crate) fn stop(&self, step: StopStep) -> Result<StopSent, String> {
        log::push(Call::Stop(self.id));
        if step == StopStep::Polite && !self.driver.declared().polite_stop {
            return Ok(StopSent::Unavailable {
                step,
                why: "the imitated backend has no polite stop",
            });
        }
        let found = self.members()?;
        let signal = match step {
            StopStep::Polite => Signal::TERM,
            StopStep::Hard => Signal::KILL,
        };
        crate::isolation::group::members::signal_descendants(found.into_keys(), signal)?;
        Ok(StopSent::Sent(step))
    }

    pub(crate) fn note_retire(&self) {
        log::push(Call::Retire(self.id));
    }

    /// What the unit showed about how it held and ended its work.
    pub(crate) fn evidence(&self, retirement: Proof) -> Evidence {
        log::push(Call::Evidence(self.id));
        let seen = lock(&self.seen);
        super::reported::evidence(
            &self.driver,
            retirement,
            seen.cap.clone().unwrap_or(CapEvent::None),
            u32::try_from(seen.escaped.len()).unwrap_or(u32::MAX),
        )
    }
}

/// Whether `who` belongs to unit `id`.
pub(crate) fn membership(id: u64, who: &Identity) -> Membership {
    match scan::member(who.pid, id) {
        Ok(Some(member)) => match &who.birth {
            fastgate_base::process::Birth::LinuxTicks { ticks, .. } if *ticks == member.started => {
                Membership::Member
            }
            _ => Membership::NotMember,
        },
        Ok(None) => Membership::NotMember,
        Err(why) => Membership::Unknown(why),
    }
}

/// What a prober that has only unit `id`'s name, and maybe its supervisor's, can tell.
pub(crate) fn presence(driver: &Driver, id: u64, supervisor: Option<&Identity>) -> Presence {
    if driver.shows(Fault::RetireUnknown) {
        return Presence::Unknown("fake: the unit's census could not be read".into());
    }
    if driver.shows(Fault::SessionMismatch) {
        // A prober in another session cannot open the unit: only a live supervisor tells.
        let alive = supervisor.is_some_and(|who| who.alive() == fastgate_base::process::Alive::Yes);
        return if alive {
            Presence::Present
        } else {
            Presence::Retiring
        };
    }
    match scan::members(id) {
        Ok(found) if !found.is_empty() => Presence::Present,
        Ok(_) => match state::lost(id) {
            Ok(true) => Presence::Retiring,
            Ok(false) => Presence::Absent,
            Err(e) => Presence::Unknown(format!("the unit's folder could not be read: {e}")),
        },
        Err(why) => Presence::Unknown(why),
    }
}

/// Ends what unit `id` still holds, from a process that has only its name, once its supervisor
/// died: each process the unit's scan finds is pinned, found in the unit again under the same
/// start, and killed, in passes until none is left or the sweep's time is up. A profile whose
/// kernel ends a dead owner's tree has nothing to sweep, so a tree still there is an error.
pub(crate) fn sweep(driver: &Driver, id: u64) -> Result<Swept, String> {
    use crate::isolation::sweep::{PASS_EVERY, sweep_end};
    log::push(Call::Sweep(id));
    if driver.shows(Fault::RetireUnknown) {
        return Err("fake: the unit's census could not be read".into());
    }
    let declared = driver.declared();
    let end = sweep_end();
    let mut sent = false;
    loop {
        let found = scan::members(id)?;
        if found.is_empty() {
            return Ok(if sent {
                Swept::Sent
            } else {
                Swept::Gone(declared.retirement)
            });
        }
        if declared.owner_death == OwnerDeath::KernelKill {
            return Err("fake: the imitated kernel ends a dead owner's tree itself".into());
        }
        for (pid, member) in found {
            kill_member(id, pid, member.started)?;
        }
        sent = true;
        if std::time::Instant::now() >= end {
            return Ok(Swept::Sent);
        }
        std::thread::sleep(PASS_EVERY);
    }
}

/// Sends SIGKILL to `pid` through its pidfd, once unit `id`'s scan finds it again under `started`.
fn kill_member(id: u64, pid: u32, started: u64) -> Result<(), String> {
    signal_pinned(pid, Signal::KILL, "could not be killed", |_| {
        Ok(scan::member(pid, id)?.is_some_and(|again| again.started == started))
    })
    .map(drop)
}

/// The words that start a grandchild in a session of its own, living 30 s, then exec the words
/// after them.
pub(crate) const ESCAPE_ONE: [&str; 4] = [
    "/bin/sh",
    "-c",
    "setsid sleep 30 </dev/null >/dev/null 2>&1 & exec \"$@\"",
    "fastgate-fake-escape",
];
