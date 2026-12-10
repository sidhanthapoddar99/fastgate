//! Making the Linux backends' units: a run's slice, a target's slice inside it, and this process's
//! own group.

use super::{Claim, CreateFault, Os, Unit};
use crate::capabilities::{Applied, Limit};
use crate::isolation::handle::Handle;
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::systemd::scope::{RunSlice, StartFailure};
use crate::process::owned;

/// A run's own slice, nested in `parent` when given, with swap off read back. A spec that leaves
/// swap on is refused, because the slice cannot be made without turning it off. It is recorded for a
/// signal to stop before the manager accepts it, and its kill evidence is held through `parent`
/// before anything runs in it.
pub(in crate::isolation) fn create_slice(
    parent: Option<&Unit>,
    spec: &UnitSpec,
    record: &dyn Fn(&Claim<'_>) -> Result<(), String>,
) -> Result<Unit, CreateFault> {
    refuse_beyond_run(spec, "a systemd run slice")?;
    if !spec.swap_off {
        return Err(CreateFault::Unsubmitted(
            "a systemd run slice always turns swap off, so it cannot leave swap on".into(),
        ));
    }
    let deadline = spec.deadline;
    let slice = owned::prepare_slice(|| {
        RunSlice::start_until(
            &spec.name.registration,
            parent.and_then(Unit::dir),
            deadline,
            |claim| record(&Claim::Slice(claim)),
        )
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
        Some(hold) => match hold(&slice.dir, Some(deadline)) {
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
            unit: slice.name.clone(),
            dir: slice.dir.clone(),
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

/// This process's own group as a run's unit: it reaps the run's trees as their subreaper and holds
/// no limit, so a spec that asks one, swap off included, is refused. It is the unit of a run whose
/// guard is off. Its name, this process, is recorded before it is returned. Inside a group, a
/// target's unit is the same group, because a group cannot hold a tree apart from its siblings.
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
    let leader = fastgate_base::process::Identity::this()
        .map_err(|e| CreateFault::Unsubmitted(format!("this process could not be named: {e}")))?;
    let handle = Handle::Group { leader };
    record(&Claim::Handle(&handle)).map_err(CreateFault::Unsubmitted)?;
    owned::own(None);
    Ok(Unit {
        handle,
        applied: Applied::not_asked(),
        os: Os::Group,
    })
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

/// Refuses a nested spec that asks a limit of its own, which a nested unit here cannot hold.
fn refuse_beyond_nested(spec: &UnitSpec, what: &str) -> Result<(), CreateFault> {
    let beyond = spec.name.level == Level::Lease
        || spec.memory.is_some()
        || spec.memory_soft.is_some()
        || spec.cpu.is_some()
        || spec.io_accounting;
    if beyond {
        return Err(CreateFault::Unsubmitted(format!(
            "{what} inside another unit takes only a target, part or case with every limit inherited"
        )));
    }
    Ok(())
}

/// Refuses a spec beyond a run's own unit, which inherits every limit but swap from its parent.
fn refuse_beyond_run(spec: &UnitSpec, what: &str) -> Result<(), CreateFault> {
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
