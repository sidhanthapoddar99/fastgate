//! The parts of exec's Linux backends the queue's launcher and store still reach below the
//! isolation interface: the user manager's lease slices, the cgroup tree, process groups and the
//! signalling of a run's tree. On Linux they are exec's own modules. On every other platform the
//! same names hold an absent half: no lease slice can exist there, a probe of one reports that it
//! cannot be read, and a check that would need one fails, so nothing claims a unit or a limit the
//! host does not have.

#[cfg(target_os = "linux")]
pub(crate) use fastgate_exec::isolation::{group, systemd};

/// The trees a Linux launcher signals: its run's slice, or the process group it leads and reaps.
#[cfg(target_os = "linux")]
pub(crate) mod signal {
    use crate::machine::handoff::Payload;
    use crate::machine::procs::Signal;
    pub(crate) use fastgate_exec::isolation::signal::Tree;

    /// The process group the launcher leads, below its direct child, the payload.
    pub(crate) fn group_tree(payload: &Payload) -> Option<Tree<'_>> {
        Some(Tree::Group {
            direct: payload.id(),
        })
    }

    /// How many live processes of the tree are left besides the launcher and its exited payload.
    pub(crate) fn others(tree: Tree<'_>, payload: u32) -> Result<usize, String> {
        let me = std::process::id();
        Ok(tree
            .members()?
            .into_iter()
            .filter(|p| *p != me && *p != payload)
            .count())
    }

    /// Signals every process of the tree.
    pub(crate) fn send(tree: Tree<'_>, sig: Signal) -> Result<(), String> {
        tree.signal(sig)
    }
}

/// A slice's cgroup folder held open, so the folder it names cannot be swapped for another.
#[cfg(target_os = "linux")]
pub(crate) type Pin = rustix::fd::OwnedFd;
#[cfg(not(target_os = "linux"))]
pub(crate) use fastgate_exec::isolation::ownership::CgroupPin as Pin;

#[cfg(not(target_os = "linux"))]
mod absent;
#[cfg(not(target_os = "linux"))]
pub(crate) use absent::{ABSENT, group, recorder, signal, systemd};
#[cfg(target_os = "linux")]
pub(crate) mod recorder;

/// The backend a new run would use: on Linux a systemd slice when the queue uses scopes and a
/// user manager can make them, else a process group; elsewhere what the host declares.
#[cfg(target_os = "linux")]
pub(crate) fn selected(scopes: bool) -> fastgate_exec::capabilities::Kind {
    use fastgate_exec::capabilities::Kind;
    if scopes && crate::scope::available() {
        Kind::Systemd
    } else {
        Kind::Group
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn selected(scopes: bool) -> fastgate_exec::capabilities::Kind {
    fastgate_exec::isolation::host::declared(scopes).backend
}

/// A new lease slice for `run`, below the cgroup `own` the caller runs in, so the caller's limits
/// bind the run, with its unit names checked against the run. No lease slice can be made on a
/// platform with no systemd user manager.
pub(crate) fn slice_for(
    run: &fastgate_base::RunId,
    own: &std::path::Path,
) -> Result<systemd::lease::Slice, String> {
    #[cfg(target_os = "linux")]
    {
        let slice = systemd::lease::Slice::for_run_at(run, Some(own));
        slice.validate(run)?;
        Ok(slice)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (run, own);
        Err(ABSENT.to_owned())
    }
}

/// What a run's unit is asked for, where the launcher makes it: the lease's registration, memory
/// and CPU class. A launcher that never makes its unit never reads it.
#[allow(dead_code)]
pub(crate) struct LeaseAsk {
    pub(crate) registration: String,
    pub(crate) memory: u64,
    pub(crate) class: fastgate_exec::isolation::types::CpuClass,
}

/// How a cancel names a unit a launcher holds whole: a Job by its name, a session by its leader.
/// `None` for a unit no launcher holds that way, which is every unit on Linux.
pub(crate) fn reached(
    unit: &fastgate_exec::isolation::handle::Handle,
) -> Option<crate::steer::Reached> {
    #[cfg(windows)]
    if let fastgate_exec::isolation::handle::Handle::Job { name, .. } = unit {
        return Some(crate::steer::Reached::Job { name: name.clone() });
    }
    #[cfg(target_os = "macos")]
    if let fastgate_exec::isolation::handle::Handle::Session { leader, .. } = unit {
        return Some(crate::steer::Reached::Session { leader: leader.pid });
    }
    let _ = unit;
    None
}
