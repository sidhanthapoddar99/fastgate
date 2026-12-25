//! Making the Linux backends' units: a run's slice, and this process's own group.

use super::{Claim, CreateFault, Os, Unit};
use crate::capabilities::{Applied, Limit};
use crate::isolation::handle::Handle;
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::systemd::scope::{LeaseHome, RunHome, RunSlice, StartFailure};
use crate::process::owned;
use fastgate_base::process::{Birth, Identity};

/// Where a run's targets go, with swap off read back: `parent`'s slice when this process is the
/// command of its lease, or else a slice of the run's own, nested in `parent` when given. A spec
/// that leaves swap on is refused, because the slice cannot be made without turning it off. It is
/// recorded for a signal to stop before the manager accepts it, and its kill evidence is held
/// through `parent` before anything runs in it.
pub(in crate::isolation) fn create_slice(
    parent: Option<&Unit>,
    spec: &UnitSpec,
    record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
) -> Result<Unit, CreateFault> {
    refuse_slice(spec)?;
    let deadline = spec.deadline;
    // A lease that outlives this process gets no targets of its own: were this process killed, only
    // the claim on a slice of the run's own lets the next sweep end what it left.
    let lease = parent
        .filter(|parent| parent.ends_with_us())
        .and_then(Unit::dir)
        .and_then(|dir| LeaseHome::of(&spec.name.registration, dir));
    let slice = owned::prepare_slice(|| {
        if let Some(lease) = lease {
            record(&Claim::Lease(lease.dir())).map_err(CreateFault::Unsubmitted)?;
            return Ok(RunHome::Lease(lease));
        }
        RunSlice::start_until(
            &spec.name.registration,
            parent.and_then(Unit::dir),
            deadline,
            |claim| record(&Claim::Slice(claim)),
        )
        .map(RunHome::Own)
        .map_err(|failure| match failure {
            StartFailure::Unsubmitted(why) => CreateFault::Unsubmitted(why),
            StartFailure::Retired(why) => CreateFault::Retired(why),
            StartFailure::Uncertain(why) => {
                owned::block_launches();
                CreateFault::Uncertain(why)
            }
        })
    })?;
    let evidence = match parent.and_then(Unit::evidence) {
        Some(hold) => match hold(slice.dir(), Some(deadline), None) {
            Ok(check) => Some(check),
            Err(why) => {
                let stopped = slice.stop_until(deadline).is_ok();
                if stopped {
                    owned::release();
                }
                return Err(CreateFault::Evidence { why, stopped });
            }
        },
        None => None,
    };
    Ok(Unit {
        handle: Handle::Slice {
            unit: slice.name().to_owned(),
            dir: slice.dir().to_owned(),
            ownership: Default::default(),
        },
        applied: Applied {
            // The slice is confirmed only once its `memory.swap.max` reads 0.
            swap_off: Limit::Kernel(()),
            ..Applied::not_asked()
        },
        os: Os::Slice {
            slice: Some(slice),
            evidence,
        },
    })
}

/// The process group this process runs in as a run's unit: this process reaps the run's trees as
/// their subreaper, and the group holds no limit, so a spec that asks one, swap off included, is
/// refused. It is the unit of a run whose guard is off. It takes no `parent`, because a group cannot
/// hold a tree apart from its siblings.
///
/// The unit is named by the group's leader, read from the kernel, so a process that asks whether
/// the group still holds work probes the group this process really runs in. When this process
/// leads its group, that is this process. When it does not, as for a coordinator in its
/// launcher's group or a command in a shell's job, the leader is the process whose ID is the
/// group's; leaving that group instead would take this process out of its launcher's group and
/// out of its terminal's foreground job. A leader that has exited is named by the group's ID with
/// an unread start, so the group's being there is all that can be told. A group whose ID cannot
/// be read is refused. The name is recorded before this process takes the run's trees as its own.
pub(in crate::isolation) fn create_group(
    parent: Option<&Unit>,
    spec: &UnitSpec,
    record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
) -> Result<Unit, CreateFault> {
    if parent.is_some() {
        return Err(CreateFault::Unsubmitted(
            "a process group is no unit inside another one".into(),
        ));
    }
    refuse_beyond_run(spec, "a process group")?;
    if spec.swap_off {
        return Err(CreateFault::Unsubmitted(
            "a process group cannot turn swap off".into(),
        ));
    }
    let leader = group_leader()?;
    let handle = Handle::Group { leader };
    record(&Claim::Handle(&handle)).map_err(CreateFault::Unsubmitted)?;
    owned::own(None);
    Ok(Unit {
        handle,
        applied: Applied::not_asked(),
        os: Os::Group,
    })
}

/// The leader of the process group this process runs in.
fn group_leader() -> Result<Identity, CreateFault> {
    let unnamed = |e: std::io::Error| {
        CreateFault::Unsubmitted(format!("this process's group could not be named: {e}"))
    };
    let me = Identity::this().map_err(unnamed)?;
    let group = rustix::process::getpgid(None)
        .map_err(|e| unnamed(e.into()))?
        .as_raw_nonzero()
        .get();
    let group = u32::try_from(group)
        .map_err(|_| CreateFault::Unsubmitted(format!("process group {group} is no process ID")))?;
    if group == me.pid {
        return Ok(me);
    }
    match Identity::of(group).map_err(unnamed)? {
        Some(leader) => Ok(leader),
        None => {
            let boot = match me.birth {
                Birth::LinuxTicks { boot, .. } => boot,
                other => {
                    return Err(CreateFault::Unsubmitted(format!(
                        "this process has no Linux birth: {other:?}"
                    )));
                }
            };
            Ok(Identity {
                pid: group,
                birth: Birth::LinuxTicks { ticks: 0, boot },
            })
        }
    }
}

/// Refuses a spec a systemd run slice cannot hold: anything beyond a run's own unit, whose limits
/// its parent holds, or swap left on.
pub(in crate::isolation) fn refuse_slice(spec: &UnitSpec) -> Result<(), CreateFault> {
    refuse_beyond_run(spec, "a systemd run slice")?;
    if !spec.swap_off {
        return Err(CreateFault::Unsubmitted(
            "a systemd run slice always turns swap off, so it cannot leave swap on".into(),
        ));
    }
    Ok(())
}

/// Refuses a spec beyond a run's own unit, which inherits every limit but swap from its parent.
pub(in crate::isolation) fn refuse_beyond_run(
    spec: &UnitSpec,
    what: &str,
) -> Result<(), CreateFault> {
    let beyond = spec.name.level != Level::Lease
        || spec.memory.is_some()
        || spec.memory_soft.is_some()
        || spec.cpu.is_some()
        || spec.io_accounting;
    if beyond {
        return Err(CreateFault::Unsubmitted(format!(
            "{what} here takes only a run's own unit with every limit but swap inherited"
        )));
    }
    Ok(())
}

/// A fake backend's unit, nested in `parent` when given, which must be a fake unit too.
#[cfg(any(test, feature = "test-isolation"))]
pub(in crate::isolation) fn create_fake(
    driver: &crate::isolation::fake::Driver,
    parent: Option<&Unit>,
    spec: &UnitSpec,
    record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
) -> Result<Unit, CreateFault> {
    let parent = match parent.map(|unit| &unit.os) {
        None => None,
        Some(Os::Fake(fake)) => Some(fake),
        Some(_) => {
            return Err(CreateFault::Unsubmitted(
                "a fake unit nests only in a fake unit".into(),
            ));
        }
    };
    let (fake, applied) = crate::isolation::fake::unit::create(driver, parent, spec, record)?;
    Ok(Unit {
        handle: fake.handle(),
        applied,
        os: Os::Fake(fake),
    })
}

#[cfg(any(test, feature = "test-isolation"))]
impl Unit {
    /// The fake unit behind this one, for a producer home that starts work in it.
    pub(crate) fn fake(&self) -> Option<&crate::isolation::fake::unit::FakeUnit> {
        match &self.os {
            Os::Fake(fake) => Some(fake),
            _ => None,
        }
    }
}
