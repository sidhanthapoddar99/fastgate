//! A fake backend's unit: real processes, each tagged with the units it belongs to, in groups of
//! their own below this process, which reaps them as their subreaper. The profile decides what
//! the unit declares, gets back, can stop politely and proves; the faults bend it on purpose.

use super::keeper::{self, Keeper, OwnerEnd};
use super::log::{self, Call};
use super::profile::{Driver, Fault, Profile};
use super::scan::{self, Member, TAG};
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

/// Units whose maker heard no reply: they may exist with nothing in them yet.
static LOST: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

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
    /// Kept last, so it is dropped once everything else of the unit is.
    _keeper: Option<Keeper>,
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    (u64::from(std::process::id()) << 24) | (NEXT.fetch_add(1, Ordering::Relaxed) & 0xff_ffff)
}

/// Makes a unit, inside `parent` when given, and records its name before returning it.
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
    if parent.is_none() {
        crate::isolation::group::tree::become_subreaper().map_err(CreateFault::Unsubmitted)?;
    }
    let handle = Handle::Fake { id };
    record(&Claim::Handle(&handle)).map_err(CreateFault::Unsubmitted)?;
    log::push(Call::Record(id));
    let keeper = match driver.profile() {
        Profile::Windows => Some(Keeper::start(id).map_err(|e| {
            CreateFault::Unsubmitted(format!("fake: the unit's keeper did not start: {e}"))
        })?),
        Profile::LinuxSystemd | Profile::LinuxGroup | Profile::Macos => None,
    };
    let unit = FakeUnit {
        driver: driver.clone(),
        id,
        tag: format!("{}/{id}", parent.map_or("", |p| p.tag.as_str())),
        asked_memory: spec.memory,
        seen: Arc::default(),
        owner: keeper.as_ref().map(Keeper::owner),
        _keeper: keeper,
    };
    if driver.shows(Fault::LostCreateReply) {
        lock(&LOST).insert(id);
        return Err(CreateFault::Uncertain(
            "fake: the unit was made, but the reply to its maker was lost".into(),
        ));
    }
    Ok((unit, driver.applied(spec)))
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
        held::hold(child, Some(self.then()))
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
        Ok(_) if lock(&LOST).contains(&id) => Presence::Retiring,
        Ok(_) => Presence::Absent,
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
