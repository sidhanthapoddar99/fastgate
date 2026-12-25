//! Which units an imitated backend refuses to make, in the words the real one gives.

use super::profile::{Driver, Profile};
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::unit::{CreateFault, refuse_beyond_run, refuse_slice};

impl Driver {
    /// Why the imitated backend refuses to make a unit for `spec`, nested in a unit when `nested`:
    /// a nested unit that asks a limit of its own, a lease nested in a process group, a process
    /// group asked for any limit or for swap off, and a systemd run slice asked for more than a
    /// run's own unit or to leave swap on, through the very check the real slice's creation runs.
    pub(crate) fn refusal(&self, nested: bool, spec: &UnitSpec) -> Option<CreateFault> {
        if !nested && self.profile() == Profile::LinuxSystemd {
            return refuse_slice(spec).err();
        }
        let what = match self.profile() {
            Profile::LinuxSystemd => "a systemd unit",
            Profile::LinuxGroup => "a process group",
            Profile::Windows => "a Job",
            Profile::Macos => "a process group in a session",
        };
        let refused = match (nested, spec.name.level, self.profile()) {
            (true, Level::Lease, Profile::LinuxGroup) => Err(nested_refusal(what)),
            (true, Level::Lease, _) => Ok(()),
            (true, _, _) => refuse_limits(spec, what),
            (false, _, Profile::LinuxGroup) => refuse_beyond_run(spec, what),
            (false, _, _) => Ok(()),
        };
        if let Err(fault) = refused {
            return Some(fault);
        }
        match self.profile() {
            Profile::LinuxGroup if spec.swap_off => Some(CreateFault::Unsubmitted(
                "a process group cannot turn swap off".into(),
            )),
            _ => None,
        }
    }
}

/// Refuses a nested spec that asks a limit of its own: every limit of a nested unit is inherited.
fn refuse_limits(spec: &UnitSpec, what: &str) -> Result<(), CreateFault> {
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
