//! Making the Linux backends' units: a run's slice, a target's slice inside it, and this process's
//! own group.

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
/// refused. It is the unit of a run whose guard is off. Inside a group, a target's unit is the same
/// group, because a group cannot hold a tree apart from its siblings.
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
    if let Some(parent) = parent {
        return group_target(parent, spec, record);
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

/// A target's, part's or case's unit inside a group: the group itself.
fn group_target(
    parent: &Unit,
    spec: &UnitSpec,
    record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
) -> Result<Unit, CreateFault> {
    if !matches!(parent.os, Os::Group) {
        return Err(CreateFault::Unsubmitted(
            "a process group's targets nest only in a process group".into(),
        ));
    }
    refuse_beyond_nested(spec, "a process group")?;
    if spec.swap_off {
        return Err(CreateFault::Unsubmitted(
            "a process group cannot turn swap off".into(),
        ));
    }
    record(&Claim::Handle(&parent.handle)).map_err(CreateFault::Unsubmitted)?;
    Ok(Unit {
        handle: parent.handle.clone(),
        applied: Applied::not_asked(),
        os: Os::Group,
    })
}

/// A target's or part's slice inside a run's slice this process made. It holds no limit of its
/// own: swap off holds through the run's slice, whose `memory.swap.max` was read back as 0. The
/// slice is made by the manager when its first process starts, and stopped with the run's slice.
pub(in crate::isolation) fn create_target(
    parent: &Unit,
    spec: &UnitSpec,
    record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
) -> Result<Unit, CreateFault> {
    refuse_beyond_nested(spec, "a systemd target slice")?;
    let slice = match spec.name.level {
        Level::Target(index) => parent.target(index),
        Level::Part { target, part } => parent.part(target, part),
        Level::Lease | Level::Case(_) => {
            return Err(CreateFault::Unsubmitted(
                "a systemd target slice is made for a target or a part".into(),
            ));
        }
    }
    .ok_or_else(|| {
        CreateFault::Unsubmitted(
            "a target slice nests only in a run slice this process made".into(),
        )
    })?;
    let handle = Handle::Slice {
        unit: slice.name.clone(),
        dir: slice.dir().to_path_buf(),
        ownership: Default::default(),
    };
    record(&Claim::Handle(&handle)).map_err(CreateFault::Unsubmitted)?;
    let swap_off = if spec.swap_off {
        parent.applied.swap_off.clone()
    } else {
        Limit::NotAsked
    };
    Ok(Unit {
        handle,
        applied: Applied {
            swap_off,
            ..Applied::not_asked()
        },
        os: Os::Target { slice },
    })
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

/// Refuses a nested spec for a lease, or one that asks a limit of its own, which a nested unit
/// here cannot hold.
pub(in crate::isolation) fn refuse_beyond_nested(
    spec: &UnitSpec,
    what: &str,
) -> Result<(), CreateFault> {
    if spec.name.level == Level::Lease {
        return Err(nested_refusal(what));
    }
    refuse_limits(spec, what)
}

/// Refuses a nested spec that asks a limit of its own: every limit of a nested unit is inherited.
pub(in crate::isolation) fn refuse_limits(spec: &UnitSpec, what: &str) -> Result<(), CreateFault> {
    let beyond = spec.memory.is_some()
        || spec.memory_soft.is_some()
        || spec.cpu.is_some()
        || spec.io_accounting;
    if beyond {
        return Err(nested_refusal(what));
    }
    Ok(())
}

fn nested_refusal(what: &str) -> CreateFault {
    CreateFault::Unsubmitted(format!(
        "{what} inside another unit takes only a target, part or case with every limit inherited"
    ))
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
