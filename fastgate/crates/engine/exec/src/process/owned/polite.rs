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

/// How soon a look that could not settle whether anything still runs is repeated.
const LOOK_AGAIN: Duration = Duration::from_millis(50);

/// Sends one `SIGTERM` to the owned tree and waits up to `grace`, counted from here, for it to
/// empty on kernel events. Returns `true` when the tree is already empty, or `false` when the
/// caller must escalate to `SIGKILL`.
pub(super) fn stop_tree(home: Option<&scope::RunHome>, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    super::linux::reap_exited_children();
    if grace.is_zero() {
        return false;
    }
    let Ok(sigchld) = SigchldPipe::open() else {
        return false;
    };
    // No new slice gets work once a stop has begun.
    let slices = home.map_or_else(Vec::new, scope::RunHome::slices);
    let mut tree = RunTree {
        events: slices.iter().filter_map(open_events).collect(),
        slices,
        deadline,
        sigchld,
    };
    fastgate_base::bounded_io::within(Some(deadline), || stop_until(&mut tree, deadline))
}

/// What the stop loop does to a tree.
trait Tree {
    /// Looks once at what is left, and keeps what it saw in `looks`.
    fn left(&mut self, looks: &mut Looks) -> Left;
    /// Asks every process of the tree to end.
    fn ask(&mut self);
    /// Waits for an event, up to `limit`. False when it could not wait.
    fn wait(&mut self, limit: Duration) -> bool;
}

fn stop_until(tree: &mut impl Tree, deadline: Instant) -> bool {
    if tree.left(&mut Looks::default()) == Left::Nothing {
        return true;
    }
    tree.ask();
    // Fresh, because asking can have found a process that the look before it missed.
    let mut looks = Looks::default();
    loop {
        let left = tree.left(&mut looks);
        let remaining = deadline.saturating_duration_since(Instant::now());
        let limit = match left {
            Left::Nothing => return true,
            Left::Unsure => remaining.min(LOOK_AGAIN),
            Left::Running => remaining,
        };
        if remaining.is_zero() || !tree.wait(limit) {
            return false;
        }
    }
}

struct RunTree {
    slices: Vec<scope::RunSlice>,
    deadline: Instant,
    sigchld: SigchldPipe,
    /// The `cgroup.events` of each slice that is still there.
    events: Vec<File>,
}

impl Tree for RunTree {
    fn left(&mut self, looks: &mut Looks) -> Left {
        self.sigchld.drain();
        super::linux::reap_exited_children();
        // Each file is read, because one whose change nobody read ends the next wait at once.
        let mut occupied = false;
        self.events.retain_mut(|events| {
            let populated = populated(events);
            occupied |= populated == Some(true);
            populated.is_some()
        });
        if occupied || !super::children().is_empty() {
            return looks.running();
        }
        if tree::no_children() == Ok(true) {
            return Left::Nothing;
        }
        looks.settle(tree::look_until(self.deadline))
    }

    fn ask(&mut self) {
        signal_all(&self.slices, self.deadline);
    }

    fn wait(&mut self, limit: Duration) -> bool {
        wait_event(&self.sigchld, &self.events, limit)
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

/// Whether the slice behind `events` holds a process, or `None` once the slice is gone. One that
/// cannot be read may hold one.
fn populated(events: &mut File) -> Option<bool> {
    match read_events(events) {
        Ok(text) => Some(cgroup::populated(&text) != Some(false)),
        Err(err) => match Errno::from_io_error(&err) {
            Some(Errno::NOENT | Errno::NODEV) => None,
            _ => Some(true),
        },
    }
}

/// What a stop still has to wait for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    Nothing,
    /// No process was seen running, but that is not settled yet. No event may announce it.
    Unsure,
    Running,
}

/// The looks at a tree whose last children may have ended while the threads that own them have not
/// collected their exits. The kernel sends nothing when that happens, so only a look can tell.
#[derive(Default)]
struct Looks {
    /// The ended children of the last look, when it saw nothing running.
    ended: Option<BTreeSet<u32>>,
}

impl Looks {
    /// One look can miss a process that was forked during it, by a parent that ended before its
    /// own entry was read. A second look that finds only children the first one saw ended settles
    /// it, because an ended process forks nothing and every orphan becomes a child of this one.
    fn settle(&mut self, look: tree::Look) -> Left {
        if !look.live.is_empty() {
            return self.running();
        }
        if !look.whole || look.ended.is_empty() {
            self.ended = None;
            return Left::Unsure;
        }
        let seen = self.ended.replace(look.ended);
        match (seen, &self.ended) {
            (Some(before), Some(now)) if now.is_subset(&before) => Left::Nothing,
            _ => Left::Unsure,
        }
    }

    /// Something still runs and may fork, so no look before this one counts.
    fn running(&mut self) -> Left {
        self.ended = None;
        Left::Running
    }
}

/// Sends `SIGTERM` once to each process the stop waits for: the slice's, and each live descendant,
/// such as a database's build script, which runs beside the slice.
fn signal_all(slices: &[scope::RunSlice], deadline: Instant) {
    let direct = super::children();
    let missed = ask_all(
        deadline,
        || running(slices, deadline),
        |pid| {
            members::signal_descendants_best_effort([pid], Signal::TERM)
                .1
                .is_none()
        },
    );
    // A child whose own signal failed is still held by its register, so its ID is its own. The
    // rest of its group is not proved to be this run's.
    for pid in direct {
        if Instant::now() < deadline && u32::try_from(pid).is_ok_and(|pid| missed.contains(&pid)) {
            super::linux::terminate_child_leader(pid);
        }
    }
}

/// Asks each process `running` lists once, and returns those that `ask` could not reach. A process
/// asked here can have forked just before, so the search repeats until it finds nobody new. No
/// search and no signal starts after `deadline`.
fn ask_all(
    deadline: Instant,
    mut running: impl FnMut() -> BTreeSet<u32>,
    mut ask: impl FnMut(u32) -> bool,
) -> BTreeSet<u32> {
    let mut asked = BTreeSet::new();
    let mut missed = BTreeSet::new();
    while Instant::now() < deadline {
        let new: Vec<u32> = running().difference(&asked).copied().collect();
        if new.is_empty() {
            break;
        }
        for pid in new {
            if Instant::now() >= deadline {
                return missed;
            }
            if !ask(pid) {
                missed.insert(pid);
            }
            asked.insert(pid);
        }
    }
    missed
}

fn running(slices: &[scope::RunSlice], deadline: Instant) -> BTreeSet<u32> {
    let mut pids: BTreeSet<u32> = super::children()
        .into_iter()
        .filter_map(|pid| u32::try_from(pid).ok())
        .collect();
    for slice in slices {
        pids.extend(slice_members::members(&slice.dir).into_iter().flatten());
    }
    pids.extend(tree::look_until(deadline).live);
    pids
}

fn wait_event(sigchld: &SigchldPipe, events: &[File], remaining: Duration) -> bool {
    let Ok(timeout) = Timespec::try_from(remaining) else {
        return false;
    };
    let mut fds = vec![PollFd::new(&sigchld.rx, PollFlags::IN)];
    let changed = PollFlags::PRI | PollFlags::ERR;
    fds.extend(events.iter().map(|file| PollFd::new(file, changed)));
    matches!(poll(&mut fds, Some(&timeout)), Ok(_) | Err(Errno::INTR))
}

#[cfg(test)]
#[path = "polite_tests.rs"]
mod tests;
