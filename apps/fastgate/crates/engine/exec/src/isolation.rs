//! Running work in an isolation unit. Only this module knows how a platform holds a process tree:
//! its backends, the unit a lease or a target runs in, how a unit is stopped and when it is shown
//! empty, and what this host's backend declares it can enforce.

pub mod handle;
pub mod host;
pub mod job;
pub mod outcome;
pub mod ownership;
pub mod phase;
pub mod poll;
mod run_unit;
pub mod spec;
pub mod stop;
pub mod types;
mod unit;
pub mod unit_name;

#[cfg(unix)]
pub mod darwin;
#[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
pub mod fake;
#[cfg(target_os = "linux")]
pub mod group;
#[cfg(target_os = "linux")]
mod held;
#[cfg(target_os = "linux")]
pub mod signal;
#[cfg(target_os = "linux")]
pub mod sweep;
#[cfg(target_os = "linux")]
pub mod systemd;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod unbuilt;
#[cfg(target_os = "macos")]
pub use darwin::backend::sweep;
#[cfg(windows)]
pub use job::backend::sweep;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub use unbuilt::sweep;

#[cfg(all(test, target_os = "linux"))]
mod contract;
#[cfg(test)]
mod shipped_tests;

#[cfg(target_os = "macos")]
pub use darwin::{Held, Running};
#[cfg(target_os = "linux")]
pub use held::{Held, Running};
#[cfg(windows)]
pub use job::{Held, Running};
pub use run_unit::RunAsk;
#[cfg(target_os = "linux")]
pub use unit::Claim;
pub use unit::{CreateFault, HoldEvidence, Unit, UnitCheck};

/// A target's memory peak, read from its slice below the lease's slice at `lease` while this run
/// still owns it; none where no slice keeps one.
pub fn leased_target_peak(
    lease: &std::path::Path,
    run_id: &str,
    index: usize,
    parts: usize,
) -> Option<u64> {
    #[cfg(target_os = "linux")]
    return systemd::scope::leased_target_peak(lease, run_id, index, parts);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (lease, run_id, index, parts);
        None
    }
}

/// How often the run slice at `slice` met its own hard memory cap so far, from the same counts its
/// launcher judges at the run's end. An error where they cannot be read, and on a host whose runs
/// have no slice.
pub fn slice_cap_hits(slice: &std::path::Path) -> Result<outcome::CapHits, String> {
    #[cfg(target_os = "linux")]
    return systemd::lease::slice_cap_hits(slice);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = slice;
        Err("this host keeps no slice memory events".into())
    }
}

/// The words every fault that says a process was killed for memory carries, by the kernel or by
/// systemd-oomd, so a caller that only has the fault's text can still tell it from another fault.
pub const KILLED_FOR_MEMORY: &str = "killed for memory";

/// Whether a fault's text says a process was killed for memory.
pub fn killed_for_memory(cause: &str) -> bool {
    cause.contains(KILLED_FOR_MEMORY)
}

/// Why no pass of the run whose unit is the slice at `slice` may be stored, if a process anywhere
/// below the slice was killed for memory, by the kernel or by systemd-oomd. An error where that
/// cannot be read, and on a host whose runs have no slice.
pub fn slice_memory_kills(slice: &std::path::Path) -> Result<Option<String>, String> {
    #[cfg(target_os = "linux")]
    return systemd::scope_kills::memory_kills_below(slice);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = slice;
        Err("this host keeps no slice memory events".into())
    }
}

use crate::capabilities::{Declared, Kind};
#[cfg(target_os = "linux")]
use fastgate_base::process::Identity;
#[cfg(target_os = "linux")]
use handle::{Handle, Membership, Presence};

#[cfg(target_os = "linux")]
use spec::{Level, UnitSpec};

/// Called first in a fastgate process: a process its launcher started held inside its run's unit
/// checks that it is there before it reads its arguments. Where nothing starts a process held,
/// there is nothing to check.
pub fn enter_held() -> std::io::Result<()> {
    #[cfg(windows)]
    return job::start::enter();
    #[cfg(not(windows))]
    return Ok(());
}

/// A unit found again by its recorded name.
pub enum Reopened {
    /// It may still hold work, and this process can stop it.
    Unit(Box<Unit>),
    /// It is gone, shown to this bar.
    Gone(crate::capabilities::Proof),
}

/// The closed set of backends. A match that misses one fails to compile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Backend {
    #[cfg(target_os = "linux")]
    Systemd(systemd::Driver),
    #[cfg(target_os = "linux")]
    Group(group::Driver),
    /// A fake of any platform's backend, for tests.
    #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
    Fake(fake::Driver),
    #[cfg(windows)]
    Job(job::Driver),
    #[cfg(target_os = "macos")]
    Darwin(darwin::Driver),
}

impl Backend {
    /// This host's backend, picked once per process: on Linux `systemd` when the user manager can
    /// make units, else `group`. A test build takes the fake that `FG_TEST_ISOLATION` names.
    pub fn host() -> Result<&'static Backend, String> {
        static HOST: std::sync::OnceLock<Result<Backend, String>> = std::sync::OnceLock::new();
        HOST.get_or_init(pick).as_ref().map_err(Clone::clone)
    }

    pub fn kind(&self) -> Kind {
        match *self {
            #[cfg(target_os = "linux")]
            Self::Systemd(_) => Kind::Systemd,
            #[cfg(target_os = "linux")]
            Self::Group(_) => Kind::Group,
            #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
            Self::Fake(ref driver) => driver.profile().kind(),
            #[cfg(windows)]
            Self::Job(_) => Kind::Job,
            #[cfg(target_os = "macos")]
            Self::Darwin(_) => Kind::Darwin,
        }
    }

    /// What this backend can enforce and measure, read from the host now.
    pub fn declared(&self) -> Declared {
        match *self {
            #[cfg(target_os = "linux")]
            Self::Systemd(_) => host::declared(true),
            #[cfg(target_os = "linux")]
            Self::Group(_) => host::declared(false),
            #[cfg(all(target_os = "linux", any(test, feature = "test-isolation")))]
            Self::Fake(ref driver) => driver.declared(),
            #[cfg(windows)]
            Self::Job(_) => job::backend::declared(),
            #[cfg(target_os = "macos")]
            Self::Darwin(_) => darwin::backend::declared(),
        }
    }

    /// Makes a unit, inside `parent` when given, and calls `record` with what names it before
    /// anything can run in it. A spec part the backend cannot apply refuses the unit, or reads
    /// back as not applied; a unit never claims a limit it did not get.
    #[cfg(target_os = "linux")]
    pub fn create(
        &self,
        parent: Option<&Unit>,
        spec: &UnitSpec,
        record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
    ) -> Result<Unit, CreateFault> {
        match self {
            Self::Systemd(_) => match (spec.name.level, parent) {
                (Level::Lease, _) => unit::create_slice(parent, spec, record),
                (_, Some(parent)) => unit::create_target(parent, spec, record),
                (_, None) => Err(CreateFault::Unsubmitted(
                    "a target, part or case unit needs the unit it nests in".into(),
                )),
            },
            Self::Group(_) => unit::create_group(parent, spec, record),
            #[cfg(any(test, feature = "test-isolation"))]
            Self::Fake(driver) => unit::create_fake(driver, parent, spec, record),
        }
    }

    /// Starts `command` in `unit`, held so that none of its workload runs before
    /// [`Held::release`]. The startup shell writes `marker` just before the workload's exec.
    #[cfg(target_os = "linux")]
    pub fn spawn(
        &self,
        unit: &Unit,
        command: &std::process::Command,
        marker: &std::path::Path,
    ) -> std::io::Result<Held> {
        if !self.names(unit.handle()) {
            return Err(std::io::Error::other("the unit belongs to another backend"));
        }
        unit.spawn(command, marker)
    }

    /// Whether `who` belongs to the unit `handle` names, or to one nested in it.
    #[cfg(target_os = "linux")]
    pub fn membership(&self, handle: &Handle, who: &Identity) -> Membership {
        if !self.names(handle) {
            return Membership::Unknown("the unit belongs to another backend".into());
        }
        unit::membership(handle, who)
    }

    /// Whether the unit `handle` names still holds work, as a process that has only its name, and
    /// its supervisor's when it has one, can tell.
    #[cfg(target_os = "linux")]
    pub fn presence(&self, handle: &Handle, supervisor: Option<&Identity>) -> Presence {
        self.presence_in(handle, supervisor, None)
    }

    /// As [`presence`](Self::presence), with the `ledger` the unit's supervisor kept of its
    /// members, which finds a process group's members that left it after their parents died.
    #[cfg(target_os = "linux")]
    pub fn presence_in(
        &self,
        handle: &Handle,
        supervisor: Option<&Identity>,
        ledger: Option<&std::path::Path>,
    ) -> Presence {
        if !self.names(handle) {
            return Presence::Unknown("the unit belongs to another backend".into());
        }
        match (self, handle) {
            (Self::Systemd(_), Handle::Slice { .. }) | (Self::Group(_), Handle::Group { .. }) => {
                // A real unit is read from the kernel, which a dead supervisor does not change.
                let _ = supervisor;
                unit::presence(handle, ledger)
            }
            #[cfg(any(test, feature = "test-isolation"))]
            (Self::Fake(driver), Handle::Fake { id }) => {
                fake::unit::presence(driver, *id, supervisor)
            }
            (Self::Systemd(_), Handle::Group { .. }) | (Self::Group(_), Handle::Slice { .. }) => {
                Presence::Unknown("the unit belongs to another backend".into())
            }
            #[cfg(any(test, feature = "test-isolation"))]
            (Self::Systemd(_) | Self::Group(_), Handle::Fake { .. })
            | (Self::Fake(_), Handle::Slice { .. } | Handle::Group { .. }) => {
                Presence::Unknown("the unit belongs to another backend".into())
            }
        }
    }

    /// The unit this process runs in, as this backend names it: the innermost systemd slice that
    /// holds it, the process group it runs in, or the innermost fake unit its tag names. `None`
    /// when it runs in no unit of this backend.
    #[cfg(target_os = "linux")]
    pub fn current(&self) -> Result<Option<Handle>, String> {
        match self {
            Self::Systemd(_) => Ok(systemd::cgroup::own()?
                .ancestors()
                .find(|dir| {
                    dir.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.ends_with(".slice"))
                })
                .map(|dir| Handle::Slice {
                    unit: dir
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default()
                        .to_owned(),
                    dir: dir.to_path_buf(),
                    ownership: Default::default(),
                })),
            Self::Group(_) => unit::group_leader()
                .map(|leader| Some(Handle::Group { leader }))
                .map_err(|fault| fault.why().to_owned()),
            #[cfg(any(test, feature = "test-isolation"))]
            Self::Fake(_) => Ok(fake::unit::current().map(|id| Handle::Fake { id })),
        }
    }

    /// The backend that names `handle`: a slice is the `systemd` backend's and a process group the
    /// `group` backend's, whichever backend this host picked, because a record outlives the choice
    /// that made it. A fake unit is the fake this test build selected.
    #[cfg(target_os = "linux")]
    pub fn naming(handle: &Handle) -> Result<Backend, String> {
        match handle {
            Handle::Slice { .. } => Ok(Self::Systemd(systemd::Driver)),
            Handle::Group { .. } => Ok(Self::Group(group::Driver)),
            #[cfg(any(test, feature = "test-isolation"))]
            Handle::Fake { .. } => match Self::host()? {
                fake @ Self::Fake(_) => Ok(fake.clone()),
                _ => Err("a fake unit is named, but this process selected no fake backend".into()),
            },
        }
    }

    /// The unit `handle` names, found again by a process that did not make it, so it can be
    /// stopped. A slice is found by its manager under its recorded ownership claim. Any other unit
    /// can only be shown gone from its name alone; while it may hold work it is an error, so the
    /// caller keeps its record.
    #[cfg(target_os = "linux")]
    pub fn reopen(&self, handle: &Handle) -> Result<Reopened, String> {
        if !self.names(handle) {
            return Err("the unit belongs to another backend".into());
        }
        match handle {
            Handle::Slice {
                unit,
                dir,
                ownership,
            } => {
                unit::reopen_slice(unit, dir, ownership).map(|unit| Reopened::Unit(Box::new(unit)))
            }
            _ => match self.presence(handle, None) {
                Presence::Absent => Ok(Reopened::Gone(self.kind().retirement())),
                Presence::Unknown(why) => Err(why),
                Presence::Present | Presence::Retiring => {
                    Err("only a slice can be stopped by a process that has only its name".into())
                }
            },
        }
    }

    /// Whether `handle` names a unit of this backend.
    #[cfg(target_os = "linux")]
    fn names(&self, handle: &Handle) -> bool {
        match (self, handle) {
            (Self::Systemd(_), Handle::Slice { .. }) | (Self::Group(_), Handle::Group { .. }) => {
                true
            }
            #[cfg(any(test, feature = "test-isolation"))]
            (Self::Fake(_), Handle::Fake { .. }) => true,
            _ => false,
        }
    }
}

#[cfg(target_os = "linux")]
fn pick() -> Result<Backend, String> {
    #[cfg(any(test, feature = "test-isolation"))]
    if let Some(selection) = std::env::var_os(fake::SELECT_ENV) {
        let selection = selection
            .into_string()
            .map_err(|_| format!("{} is not text", fake::SELECT_ENV))?;
        return fake::Driver::parse(&selection).map(Backend::Fake);
    }
    match host::readings(true).manager {
        Ok(true) => Ok(Backend::Systemd(systemd::Driver)),
        Ok(false) => Ok(Backend::Group(group::Driver)),
        Err(why) => Err(format!("the user manager could not be checked: {why}")),
    }
}

#[cfg(windows)]
fn pick() -> Result<Backend, String> {
    Ok(Backend::Job(job::Driver))
}

#[cfg(target_os = "macos")]
fn pick() -> Result<Backend, String> {
    Ok(Backend::Darwin(darwin::Driver))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn pick() -> Result<Backend, String> {
    Err(unbuilt::NOT_BUILT.into())
}
