//! A fake backend's unit: real processes, each tagged with the units it belongs to, in groups of
//! their own below this process, which reaps them as their subreaper. The profile decides what
//! the unit declares, gets back, can stop politely and proves; the faults bend it on purpose.

use super::keeper::{self, Keeper, OwnerEnd};
use super::log::{self, Call};
use super::profile::{Driver, Fault, Profile};
use super::scan::{self, Member, TAG};
use super::state;
use crate::capabilities::{Applied, CapEvent, Escape, Evidence, Proof};
use crate::isolation::handle::{Census, Handle, Membership, Presence};
use crate::isolation::held::{self, Held, Then};
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::stop::{StopSent, StopStep};
use crate::isolation::unit::{Claim, CreateFault};
use fastgate_base::process::Identity;
use rustix::process::Signal;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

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
    seen: Arc<Mutex<Seen>>,
    owner: Option<OwnerEnd>,
    keeper: Option<Keeper>,
    /// Whether the unit's maker heard no reply, so its folder outlives it.
    lost: bool,
}

fn next_id() -> u64 {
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
        seen: Arc::default(),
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

    /// Starts `command` in this unit behind the startup shell.
    pub(crate) fn spawn(&self, command: &Command, marker: &Path) -> std::io::Result<Held> {
        log::push(Call::Spawn(self.id));
        let prefix = crate::isolation::systemd::scope::startup_prefix(
            None,
            marker,
            &[],
            crate::isolation::systemd::scope::Environment::default(),
        )
        .map_err(std::io::Error::other)?;
        let escaping;
        let command = if self.driver.shows(Fault::EscapeOne) {
            escaping = escape_one(command);
            &escaping
        } else {
            command
        };
        let child = held::launch(prefix, command, &[(TAG.into(), self.tag.clone())], true)?;
        let held = held::hold(child, Some(self.then()))?;
        if let fastgate_base::process::Birth::LinuxTicks { ticks, .. } = held.identity().birth {
            let started = [(held.identity().pid, ticks)];
            if let Err(e) = state::record(&scan::chain(&self.tag), &started) {
                held.abandon();
                return Err(std::io::Error::other(format!(
                    "fake: the unit's ledger could not be written: {e}"
                )));
            }
        }
        Ok(held)
    }

    /// What happens once a workload is let run: the faults that act on running work.
    fn then(&self) -> Then {
        let (id, seen, owner) = (self.id, Arc::clone(&self.seen), self.owner.clone());
        let budget = self.asked_memory.unwrap_or(0);
        let act = [
            Fault::CapKill,
            Fault::PolicedOver,
            Fault::CapReached,
            Fault::SupervisorCrash,
        ]
        .map(|fault| self.driver.shows(fault));
        Box::new(move |_| {
            log::push(Call::Release(id));
            let [cap_kill, policed, reached, crash] = act;
            if cap_kill || policed {
                let killed = scan::members(id)
                    .map(|found| {
                        let _ = crate::isolation::group::members::signal_descendants(
                            found.keys().copied(),
                            Signal::KILL,
                        );
                        found.len() as u64
                    })
                    .unwrap_or(0);
                lock(&seen).cap = Some(if cap_kill {
                    CapEvent::KernelKill {
                        count: killed.max(1),
                    }
                } else {
                    CapEvent::Policed {
                        sampled: budget.saturating_add(1),
                        budget,
                    }
                });
            }
            if reached {
                lock(&seen).cap = Some(CapEvent::ReachedDuring { bytes: budget });
            }
            if crash && let Some(owner) = &owner {
                keeper::cut(owner);
            }
        })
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
        let declared = self.driver.declared();
        let seen = lock(&self.seen);
        Evidence {
            peak: declared.peak.1,
            polite_stop: declared.polite_stop,
            escape: declared.escape,
            retirement,
            cap: seen.cap.clone().unwrap_or(CapEvent::None),
            escaped: u32::try_from(seen.escaped.len()).unwrap_or(u32::MAX),
        }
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

/// `command`, with a grandchild that starts a session of its own and lives 30 s first.
fn escape_one(command: &Command) -> Command {
    let mut wrapped = Command::new("/bin/sh");
    wrapped
        .args([
            "-c",
            "setsid sleep 30 </dev/null >/dev/null 2>&1 & exec \"$@\"",
            "fastgate-fake-escape",
        ])
        .arg(command.get_program())
        .args(command.get_args());
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => wrapped.env(name, value),
            None => wrapped.env_remove(name),
        };
    }
    if let Some(dir) = command.get_current_dir() {
        wrapped.current_dir(dir);
    }
    wrapped
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
