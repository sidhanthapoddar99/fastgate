//! Polite stop for a Linux worker's owned slice or subreaped process tree: sends one SIGTERM to
//! every descendant and waits by kernel events (`cgroup.events` and a `SIGCHLD` pipe), bounded by
//! the stop grace, with no polling loop.

use crate::isolation::group::{members, tree};
use crate::isolation::systemd::{cgroup, members as slice_members, scope};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Mode, OFlags, openat};
use rustix::io::Errno;
use rustix::process::Signal;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

struct SigchldPipe {
    rx: UnixStream,
    id: signal_hook::SigId,
}

impl SigchldPipe {
    fn open() -> io::Result<Self> {
        let (rx, tx) = UnixStream::pair()?;
        rx.set_nonblocking(true)?;
        let id = signal_hook::low_level::pipe::register(signal_hook::consts::SIGCHLD, tx)?;
        Ok(Self { rx, id })
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        while matches!((&self.rx).read(&mut buf), Ok(n) if n > 0) {}
    }
}

impl Drop for SigchldPipe {
    fn drop(&mut self) {
        signal_hook::low_level::unregister(self.id);
    }
}

/// Sends one `SIGTERM` to the owned tree and waits up to `grace` for it to empty on kernel events.
/// Returns `true` when the tree is already empty, or `false` when the caller must escalate to
/// `SIGKILL`.
pub(super) fn stop_tree(slice: Option<&scope::RunSlice>, grace: Duration) -> bool {
    super::linux::reap_exited_children();
    if grace.is_zero() {
        return false;
    }
    let Ok(sigchld) = SigchldPipe::open() else {
        return false;
    };
    let mut events = slice.and_then(open_events);
    if tree_empty(&mut events) {
        return true;
    }
    let deadline = Instant::now() + grace;
    signal_all(slice, deadline);
    loop {
        sigchld.drain();
        if tree_empty(&mut events) {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || !wait_event(&sigchld, events.as_ref(), remaining) {
            return false;
        }
    }
}

fn open_events(slice: &scope::RunSlice) -> Option<File> {
    let pin = slice.pin()?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    let fd = openat(pin.as_ref(), "cgroup.events", flags, Mode::empty()).ok()?;
    let mut file = File::from(fd);
    let _ = read_events(&mut file);
    Some(file)
}

fn read_events(file: &mut File) -> io::Result<String> {
    file.rewind()?;
    let mut text = String::new();
    file.take(4096).read_to_string(&mut text)?;
    Ok(text)
}

fn cgroup_empty(events: &mut Option<File>) -> bool {
    let Some(file) = events.as_mut() else {
        return true;
    };
    match read_events(file) {
        Ok(text) => cgroup::populated(&text) == Some(false),
        Err(err)
            if matches!(
                Errno::from_io_error(&err),
                Some(Errno::NOENT | Errno::NODEV)
            ) =>
        {
            *events = None;
            true
        }
        Err(_) => false,
    }
}

fn tree_empty(events: &mut Option<File>) -> bool {
    super::linux::reap_exited_children();
    let empty_cgroup = cgroup_empty(events);
    empty_cgroup
        && super::children().is_empty()
        && (tree::no_children() == Ok(true) || only_ended_children())
}

/// Whether every child left has ended and waits for the thread that owns it to collect its exit.
/// The kernel sends nothing when that happens, so a stop that waited for it would sleep on.
fn only_ended_children() -> bool {
    let (live, fault) = tree::leftovers();
    live.is_empty() && fault.is_none()
}

/// Sends `SIGTERM` once to each process the stop waits for. A process signalled here can have
/// forked just before, so the search repeats until it finds nobody new.
fn signal_all(slice: Option<&scope::RunSlice>, deadline: Instant) {
    let direct = super::children();
    let mut asked = BTreeSet::new();
    let mut delivered = BTreeSet::new();
    let mut failed = false;
    loop {
        let new: BTreeSet<u32> = running(slice).difference(&asked).copied().collect();
        if new.is_empty() || Instant::now() >= deadline {
            break;
        }
        let (reached, err) = members::signal_descendants_best_effort(new.clone(), Signal::TERM);
        delivered.extend(reached);
        failed |= err.is_some();
        asked.extend(new);
    }
    if failed {
        signal_unreached(&direct, &delivered);
    }
}

/// Every process the stop waits for: the slice's, and each live descendant, such as a database's
/// build script, which runs beside the slice.
fn running(slice: Option<&scope::RunSlice>) -> BTreeSet<u32> {
    let mut pids: BTreeSet<u32> = super::children()
        .into_iter()
        .filter_map(|pid| u32::try_from(pid).ok())
        .collect();
    if let Some(slice) = slice
        && let Ok(in_slice) = slice_members::members(&slice.dir)
    {
        pids.extend(in_slice);
    }
    pids.extend(tree::leftovers().0.into_iter().map(|proc| proc.pid));
    pids
}

/// The children whose own signal failed, by group or alone.
fn signal_unreached(direct: &BTreeSet<i32>, delivered: &BTreeSet<u32>) {
    for action in fallback_actions(direct, delivered, |pid| {
        i32::try_from(pid)
            .ok()
            .and_then(|raw| tree::group_start(raw).ok().flatten())
            .map(|(group, _)| group)
    }) {
        match action {
            Fallback::Group(pid) => {
                super::linux::terminate_child(pid);
            }
            Fallback::Leader(pid) => {
                super::linux::terminate_child_leader(pid);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fallback {
    /// No member of `pid`'s process group received `SIGTERM` yet; safe to signal the group.
    Group(i32),
    /// A same-group helper already received `SIGTERM` (or a delivered PID's group could not be
    /// proven distinct); retry only the held leader PID to avoid repeating `SIGTERM` to helpers.
    Leader(i32),
}

fn fallback_actions(
    direct: &BTreeSet<i32>,
    delivered: &BTreeSet<u32>,
    mut group_of: impl FnMut(u32) -> Option<i32>,
) -> Vec<Fallback> {
    let mut delivered_groups = BTreeSet::new();
    let mut unknown_group = false;
    for &pid in delivered {
        match group_of(pid) {
            Some(group) => {
                delivered_groups.insert(group);
            }
            None => unknown_group = true,
        }
    }
    direct
        .iter()
        .copied()
        .filter(|&pid| u32::try_from(pid).is_ok_and(|raw| !delivered.contains(&raw)))
        .map(|pid| {
            if unknown_group || delivered_groups.contains(&pid) {
                Fallback::Leader(pid)
            } else {
                Fallback::Group(pid)
            }
        })
        .collect()
}

fn wait_event(sigchld: &SigchldPipe, events: Option<&File>, remaining: Duration) -> bool {
    let Ok(timeout) = Timespec::try_from(remaining) else {
        return false;
    };
    let result = match events {
        Some(file) => {
            let mut fds = [
                PollFd::new(&sigchld.rx, PollFlags::IN),
                PollFd::new(file, PollFlags::PRI | PollFlags::ERR),
            ];
            poll(&mut fds, Some(&timeout))
        }
        None => {
            let mut fds = [PollFd::new(&sigchld.rx, PollFlags::IN)];
            poll(&mut fds, Some(&timeout))
        }
    };
    matches!(result, Ok(_) | Err(Errno::INTR))
}

#[cfg(test)]
mod tests {
    use super::{Fallback, fallback_actions};
    use std::collections::BTreeSet;

    #[test]
    fn failed_leader_with_successful_same_group_helper_retries_leader_only() {
        let direct = BTreeSet::from([100, 200, 300]);
        // Leader 100 failed, same-group helper 101 succeeded; leader 200 succeeded;
        // leader 300 had no deliveries in its group.
        let delivered = BTreeSet::from([101, 200]);
        let actions = fallback_actions(&direct, &delivered, |pid| match pid {
            101 => Some(100),
            200 => Some(200),
            _ => None,
        });
        assert_eq!(actions, vec![Fallback::Leader(100), Fallback::Group(300)]);
    }

    #[test]
    fn unreadable_delivered_group_falls_back_to_leader_only_never_group() {
        let direct = BTreeSet::from([100]);
        let delivered = BTreeSet::from([101]);
        let actions = fallback_actions(&direct, &delivered, |_| None);
        assert_eq!(actions, vec![Fallback::Leader(100)]);
    }
}

#[cfg(test)]
mod stop_tests {
    use super::stop_tree;
    use crate::rerun;
    use std::process::Command;
    use std::time::{Duration, Instant};

    const ALONE: &str = "FASTGATE_STOP_TEST";
    const GRACE: Duration = Duration::from_secs(8);

    /// Runs `case` in a process of its own, because a stop signals every child of its process.
    fn alone(name: &str, case: impl FnOnce()) {
        if std::env::var_os(ALONE).is_some() {
            return case();
        }
        let output = rerun::again(module_path!(), name)
            .env(ALONE, "1")
            .output()
            .expect("the test binary runs");
        rerun::passed(&output, name);
    }

    /// Stops a child that no register of this run names, and whose owner collects its exit
    /// `late` after it ended.
    fn stops_at_once(script: &str, late: Duration) {
        let mut child =
            fastgate_base::reaper::spawn(Command::new("sh").args(["-c", script])).expect("a child");
        let pid = rustix::process::Pid::from_child(&child);
        let owner = std::thread::spawn(move || {
            let id = rustix::process::WaitId::Pid(pid);
            let _ = rustix::process::waitid(
                id,
                rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT,
            );
            std::thread::sleep(late);
            child.wait().expect("collected");
        });
        let began = Instant::now();
        assert!(stop_tree(None, GRACE), "the grace ran out");
        assert!(began.elapsed() < GRACE / 2, "took {:?}", began.elapsed());
        owner.join().expect("the owner");
    }

    #[test]
    fn a_stop_signals_a_child_that_runs_beside_the_slice() {
        alone("a_stop_signals_a_child_that_runs_beside_the_slice", || {
            stops_at_once("exec sleep 30", Duration::ZERO);
        });
    }

    #[test]
    fn a_stop_does_not_wait_for_an_ended_child_to_be_collected() {
        alone(
            "a_stop_does_not_wait_for_an_ended_child_to_be_collected",
            || stops_at_once("sleep 0.3", Duration::from_secs(6)),
        );
    }
}
