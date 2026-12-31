//! What the macOS backend does with a unit. A lease's unit is the session its launcher leads, and
//! a thread follows it while the unit lives: it tracks the members, keeps the ledger and polices
//! the budget. A target's, a part's or a case's unit is a process group started at its spawn, held
//! by this process until a census shows it empty.

use super::{CreateFault, Os, Unit};
use crate::capabilities::{CapEvent, Evidence, Kind, PeakKind, Proof};
use crate::isolation::darwin::census::Leader;
use crate::isolation::darwin::group::{Group, native_watch};
use crate::isolation::darwin::held::{Held, Streams};
use crate::isolation::darwin::ledger::Ledger;
use crate::isolation::darwin::tracker::Tracker;
use crate::isolation::darwin::watch::Watch;
use crate::isolation::darwin::{applied, backend};
use crate::isolation::handle::{Census, Handle};
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::stop::{StopSent, StopStep};
use fastgate_base::process::Identity;
use fastgate_base::sync::lock;
use std::io;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How often a session's thread follows it.
const FOLLOW: Duration = Duration::from_millis(20);

/// A session's watch and the thread that follows it.
pub(in crate::isolation) struct Followed {
    watch: Arc<Mutex<Watch>>,
    stop: Arc<AtomicBool>,
}

impl Followed {
    fn start(watch: Watch) -> io::Result<Self> {
        let watch = Arc::new(Mutex::new(watch));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, done) = (watch.clone(), stop.clone());
        std::thread::Builder::new()
            .name("fastgate-session-watch".into())
            .spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    lock(&shared).tick(Instant::now());
                    std::thread::sleep(FOLLOW);
                }
            })?;
        Ok(Self { watch, stop })
    }

    fn watch(&self) -> MutexGuard<'_, Watch> {
        lock(&self.watch)
    }
}

impl Drop for Followed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A darwin unit's own state.
pub(in crate::isolation) enum DarwinUnit {
    /// The session this process leads.
    Session(Followed),
    /// A process group, from its spawn on.
    Group {
        group: Box<Mutex<Option<Group>>>,
        budget: Option<u64>,
    },
}

/// Makes the unit of `spec`: this process's own session at the lease level, which it starts
/// leading here when it does not yet, else a process group inside `parent`'s session, which its
/// spawn starts. `record` is given the unit's name before anything can run in it.
pub(in crate::isolation) fn create_darwin(
    parent: Option<&Unit>,
    spec: &UnitSpec,
    record: &dyn Fn(&Handle) -> Result<(), String>,
) -> Result<Unit, CreateFault> {
    let declared = backend::declared();
    let applied = applied(spec, &declared);
    let budget = match applied.memory {
        crate::capabilities::Limit::Policed { value, .. } => Some(value),
        _ => None,
    };
    let (handle, os) = match (spec.name.level, parent) {
        (Level::Lease, _) => {
            let session = backend::lead_session().map_err(CreateFault::Unsubmitted)?;
            let leader = Identity::this().map_err(|e| CreateFault::Unsubmitted(e.to_string()))?;
            let handle = Handle::Session { leader, session };
            record(&handle).map_err(CreateFault::Unsubmitted)?;
            let mut watch = native_watch(Tracker::new(session, true, std::process::id()));
            watch.police(budget);
            let followed = Followed::start(watch)
                .map_err(|e| CreateFault::Unsubmitted(format!("the session's watch: {e}")))?;
            (handle, DarwinUnit::Session(followed))
        }
        (
            _,
            Some(
                parent @ Unit {
                    os: Os::Darwin(_), ..
                },
            ),
        ) => {
            let handle = parent.handle.clone();
            record(&handle).map_err(CreateFault::Unsubmitted)?;
            let group = Box::new(Mutex::new(None));
            (handle, DarwinUnit::Group { group, budget })
        }
        (_, _) => {
            return Err(CreateFault::Unsubmitted(
                "a target, part or case group nests only in a session unit".into(),
            ));
        }
    };
    Ok(Unit {
        handle,
        applied,
        os: Os::Darwin(os),
    })
}

impl Unit {
    fn darwin(&self) -> &DarwinUnit {
        match &self.os {
            Os::Darwin(unit) => unit,
        }
    }

    /// Writes every member of this session into the ledger at `file`, now and as each is seen.
    pub fn keep_ledger(&self, file: &Path) -> io::Result<()> {
        let DarwinUnit::Session(followed) = self.darwin() else {
            return Err(io::Error::other("only a session keeps a ledger"));
        };
        let launcher = Identity::this()?;
        followed
            .watch()
            .keep_ledger(Ledger::new(file, launcher))
            .map_err(io::Error::other)
    }

    /// Starts `command` as the leader of this group unit. A session unit holds nested target,
    /// part or case groups and never starts a group directly.
    pub fn spawn_group(&self, command: &mut Command) -> io::Result<Held> {
        let DarwinUnit::Group {
            group: slot,
            budget,
        } = self.darwin()
        else {
            return Err(io::Error::other(
                "a process group cannot start directly in a session unit",
            ));
        };
        let mut held_slot = lock(slot);
        if held_slot.is_some() {
            return Err(io::Error::other("this unit's group is already started"));
        }
        let mut group = Group::spawn(command, *budget)?;
        let child = group
            .child_mut()
            .ok_or_else(|| io::Error::other("the group's leader is already reaped"))?;
        let streams = Streams {
            stdin: child.stdin.take(),
            stdout: child.stdout.take(),
            stderr: child.stderr.take(),
        };
        let held = Held::new(group.leader().clone(), streams);
        *held_slot = Some(group);
        Ok(held)
    }

    /// The exit of this unit's group leader, once it exited; the leader stays unreaped until a
    /// census shows the group empty.
    pub fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        match self.darwin() {
            DarwinUnit::Group { group, .. } => match lock(group).as_mut() {
                Some(group) => group.try_wait(),
                None => Ok(None),
            },
            DarwinUnit::Session(_) => Err(io::Error::other("a session has no leader to wait on")),
        }
    }

    /// A session keeps its own ledger of members, which readers already use, so no other proof
    /// of being empty is written.
    pub fn note_empty(&self, _file: &std::path::Path) -> Result<(), String> {
        Ok(())
    }

    /// Whether the unit holds a process now, shown by every member ended and a clean scan.
    pub fn census(&self) -> Census {
        match self.darwin() {
            DarwinUnit::Session(followed) => followed.watch().census(Leader::NONE),
            DarwinUnit::Group { group, .. } => match lock(group).as_mut() {
                Some(group) => group.census(),
                None => Census::Empty(Proof::Observed),
            },
        }
    }

    /// Sends one step of a stop to every member: the terminate signal, or the freeze and the kill.
    pub fn stop(&self, step: StopStep) -> Result<StopSent, String> {
        match self.darwin() {
            DarwinUnit::Session(followed) => followed.watch().stop(step)?,
            DarwinUnit::Group { group, .. } => {
                if let Some(group) = lock(group).as_mut() {
                    group.stop(step)?;
                }
            }
        }
        Ok(StopSent::Sent(step))
    }

    /// The largest summed footprint sampled, a lower bound of the true peak.
    pub fn peak(&self) -> Option<u64> {
        self.with_watch(Watch::peak)
    }

    pub(super) fn darwin_ledger_trouble(&self) -> Option<String> {
        self.with_watch(|watch| watch.ledger_trouble().map(str::to_owned))
    }

    fn with_watch<T>(&self, read: impl FnOnce(&Watch) -> Option<T>) -> Option<T> {
        match self.darwin() {
            DarwinUnit::Session(followed) => read(&followed.watch()),
            DarwinUnit::Group { group, .. } => lock(group).as_ref().and_then(|g| read(g.watch())),
        }
    }

    /// What the unit showed about how it held and ended its work, once retired to `retirement`.
    pub fn seen(&self, retirement: Proof) -> Evidence {
        let cap = self
            .with_watch(|watch| watch.policed())
            .map_or(CapEvent::None, |kill| CapEvent::Policed {
                sampled: kill.sampled,
                budget: kill.budget,
            });
        Evidence {
            peak: PeakKind::Footprint,
            polite_stop: Kind::Darwin.polite_stop(),
            escape: Kind::Darwin.escape(),
            retirement,
            cap,
            escaped: self.with_watch(|watch| Some(watch.escaped())).unwrap_or(0),
        }
    }

    pub(super) fn note_retire(&self) {}

    /// Ends the unit's work and waits until a census shows it empty.
    pub(super) fn close_darwin(&self) -> Result<(), String> {
        match self.retire(
            crate::isolation::stop::StopReason::Cancel,
            Duration::from_secs(3),
        ) {
            crate::isolation::handle::Retirement::Proved(_) => {
                if let DarwinUnit::Group { group, .. } = self.darwin()
                    && let Some(group) = lock(group).as_mut()
                {
                    group.retire(Instant::now()).map_err(|e| e.to_string())??;
                }
                if let DarwinUnit::Session(followed) = self.darwin() {
                    followed.watch().end();
                }
                Ok(())
            }
            crate::isolation::handle::Retirement::Unknown(why) => Err(why),
        }
    }
}
