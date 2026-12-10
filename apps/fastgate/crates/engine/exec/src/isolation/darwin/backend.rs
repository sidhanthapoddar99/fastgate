//! The isolation interface on macOS, where the darwin backend is the only one.

use super::Driver;
use super::census::{self, Leader};
use super::source::{Native, ProcSource};
use super::stop::{self, Kernel};
use super::tracker::Tracker;
use crate::capabilities::Declared;
use crate::isolation::handle::{Census, Handle, Membership, Presence, Swept};
use crate::isolation::spec::UnitSpec;
use crate::isolation::{Backend, CreateFault, Held, Reopened, Unit};
use fastgate_base::process::Identity;
use std::path::Path;

/// What this host's sessions hold, probed once per process from this process's own footprint.
pub(in crate::isolation) fn declared() -> Declared {
    static DECLARED: std::sync::OnceLock<Declared> = std::sync::OnceLock::new();
    DECLARED
        .get_or_init(|| Declared::darwin(Native.footprint(std::process::id())))
        .clone()
}

/// Makes this process the leader of a session of its own, and gives the session's number. A
/// process that already leads one keeps it; a process group leader cannot start one.
pub(in crate::isolation) fn lead_session() -> Result<u32, String> {
    let me = std::process::id();
    match rustix::process::setsid() {
        Ok(session) => Ok(session.as_raw_nonzero().get().unsigned_abs()),
        Err(rustix::io::Errno::PERM) if super::source::own_session()? == me => Ok(me),
        Err(e) => Err(format!(
            "this process could not start a session of its own: {e}; a group leader cannot"
        )),
    }
}

fn session(handle: &Handle) -> Result<(&Identity, u32), String> {
    match handle {
        Handle::Session { leader, session } => Ok((leader, *session)),
        _ => Err("the unit belongs to another backend".into()),
    }
}

fn ledger(
    file: Option<&Path>,
    launcher: Option<&Identity>,
) -> Result<Option<Vec<Identity>>, String> {
    match (file, launcher) {
        (None, _) => Ok(None),
        (Some(file), None) => super::ledger::read(file),
        (Some(file), Some(launcher)) => super::ledger::read_for(file, launcher),
    }
}

impl Backend {
    /// Makes the unit `spec` asks for. `record` is given its name before anything can run in it.
    pub fn create(
        &self,
        parent: Option<&Unit>,
        spec: &UnitSpec,
        record: &dyn Fn(&Handle) -> Result<(), String>,
    ) -> Result<Unit, CreateFault> {
        let Self::Darwin(Driver) = self;
        crate::isolation::unit::create_darwin(parent, spec, record)
    }

    /// Starts `command` as the leader of a process group in `unit`.
    pub fn spawn(&self, unit: &Unit, command: &mut std::process::Command) -> std::io::Result<Held> {
        unit.spawn_group(command)
    }

    /// Whether `who` runs in the session `handle` names: its session is the leader's, and its
    /// birth is the one the caller knows.
    pub fn membership(&self, handle: &Handle, who: &Identity) -> Membership {
        let (_, number) = match session(handle) {
            Ok(found) => found,
            Err(why) => return Membership::Unknown(why),
        };
        match Native.read(who.pid) {
            super::source::Read::Live(now) if now.identity == *who => {
                if now.session == number {
                    Membership::Member
                } else {
                    Membership::NotMember
                }
            }
            super::source::Read::Live(_)
            | super::source::Read::Exited
            | super::source::Read::Gone => Membership::NotMember,
            super::source::Read::Unread(why) => Membership::Unknown(why),
        }
    }

    /// Whether the session `handle` names still holds work. Its leader, recorded in the handle,
    /// answers while it runs, so `supervisor` is not read.
    pub fn presence(&self, handle: &Handle, supervisor: Option<&Identity>) -> Presence {
        self.presence_in(handle, supervisor, None)
    }

    /// As [`presence`](Self::presence), with the `ledger` the leader kept of its members.
    pub fn presence_in(
        &self,
        handle: &Handle,
        supervisor: Option<&Identity>,
        file: Option<&Path>,
    ) -> Presence {
        let _ = supervisor;
        match session(handle) {
            Ok((leader, number)) => census::presence(&Native, leader, number, ledger(file, None)),
            Err(why) => Presence::Unknown(why),
        }
    }

    /// The session this process runs in, when another process leads it as a lease's unit: its
    /// leader is found by the session's number.
    pub fn current(&self) -> Result<Option<Handle>, String> {
        let number = super::source::own_session()?;
        match Identity::of(number).map_err(|e| e.to_string())? {
            Some(leader) => Ok(Some(Handle::Session {
                leader,
                session: number,
            })),
            None => Ok(None),
        }
    }

    /// A session found by its name can be shown gone; while it may hold work, only a sweep ends it.
    pub fn reopen(&self, handle: &Handle) -> Result<Reopened, String> {
        match self.presence(handle, None) {
            Presence::Absent => Ok(Reopened::Gone(self.kind().retirement())),
            Presence::Unknown(why) => Err(why),
            Presence::Present | Presence::Retiring => {
                Err("a session is ended by its launcher, or by a sweep once it dies".into())
            }
        }
    }

    /// Ends the session of a dead launcher: freezes and kills every member its own ledger names
    /// and every process still in the session. A ledger another launcher wrote ties nothing, so
    /// without the launcher's own ledger the sweep ends only what runs in the session. It refuses,
    /// sending nothing, when the supervisor does not lead the session, when it lives or its death
    /// cannot be proved, and when this process runs inside the session.
    pub fn sweep(
        &self,
        handle: &Handle,
        supervisor: &Identity,
        file: Option<&Path>,
    ) -> Result<Swept, String> {
        self.sweepable(handle, supervisor)?;
        if !sweep::proved_dead(supervisor)? {
            return Err(format!(
                "its supervisor, process {}, still runs",
                supervisor.pid
            ));
        }
        let me = Identity::this().map_err(|e| format!("this process cannot read itself: {e}"))?;
        match self.membership(handle, &me) {
            Membership::NotMember => {}
            Membership::Member => {
                return Err("this process runs inside the session, so it does not sweep it".into());
            }
            Membership::Unknown(why) => return Err(why),
        }
        let (leader, number) = session(handle)?;
        let named = ledger(file, Some(leader))?.unwrap_or_default();
        let mut tracker = Tracker::new(number, true, std::process::id());
        tracker.scan(&Native)?;
        let mut found = tracker.unended();
        found.extend(named);
        if found.is_empty() {
            return match census::presence(&Native, leader, number, Ok(None)) {
                Presence::Absent => Ok(Swept::Gone(self.kind().retirement())),
                Presence::Unknown(why) => Err(why),
                Presence::Present | Presence::Retiring => Err("the session's launcher runs".into()),
            };
        }
        let mut sweep = Tracker::new(number, true, std::process::id());
        for member in &found {
            if let super::source::Read::Live(now) = Native.read(member.pid)
                && now.identity == *member
            {
                sweep.take(&now);
            }
        }
        stop::hard(&mut sweep, &Native, &Kernel)?;
        match census::census(&mut sweep, &Native, Leader::NONE) {
            Census::Empty(proof) => Ok(Swept::Gone(proof)),
            Census::Populated { .. } | Census::Unreadable(_) => Ok(Swept::Sent),
        }
    }

    /// Whether the session `handle` names could be swept once `supervisor` is dead: only when the
    /// supervisor leads it, because only then is every process in it the run's.
    pub fn sweepable(&self, handle: &Handle, supervisor: &Identity) -> Result<(), String> {
        let (leader, number) = session(handle)?;
        if leader == supervisor {
            Ok(())
        } else {
            Err(format!(
                "session {number} is led by another process than its supervisor, so its members \
                 are not only the run's"
            ))
        }
    }

    /// The backend that names `handle`.
    pub fn naming(handle: &Handle) -> Result<Backend, String> {
        match handle {
            Handle::Session { .. } => Ok(Self::Darwin(Driver)),
            _ => Err("only a session is named on this platform".into()),
        }
    }
}

/// Proving a launcher dead, which a sweep needs.
pub mod sweep {
    use crate::isolation::darwin::census::{Leader, Seen, seen};
    use crate::isolation::darwin::source::Native;
    use fastgate_base::process::Identity;

    /// Whether `who` is shown dead: its ID names no process born when it was, or a zombie.
    pub fn proved_dead(who: &Identity) -> Result<bool, String> {
        match seen(&Native, who, Leader::NONE) {
            Seen::Running => Ok(false),
            Seen::Ended => Ok(true),
            Seen::Unread(why) => Err(why),
        }
    }
}
