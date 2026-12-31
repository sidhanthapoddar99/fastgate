//! A target's producers as process groups in this process's session. A group's placement is part
//! of its spawn, so nothing can hold a started producer back from its work: the queue's checks
//! run first, and the spawn happens only once the final one authorized it. Each group's leader is
//! kept unreaped while anything of its group may still run, so the group's number stays its own;
//! it is reaped only once a census shows the group empty.

use super::group::{Group, Unread};
use super::trail::Trail;
use super::watch::ForkEvents;
use crate::isolation::stop::StopStep;
use crate::process::Retire;
use crate::process::owned::{self, WorkPhase};
use crate::producer::{Composed, Ending, Gate, Retired};
use fastgate_base::process::{ExitWaiter, Identity};
use fastgate_base::sync::lock;
use fastgate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// How long a group stopped hard may take to show empty.
const AFTER_KILL: Duration = Duration::from_secs(5);

/// How often a waiting leader's group is followed: its forks tracked and its footprint sampled.
const FOLLOW: Duration = super::SAMPLE_EVERY;

/// Every group a home of this process holds, so a stop with no home in hand still reaches each.
static LIVE: Mutex<Vec<Weak<Mutex<Group>>>> = Mutex::new(Vec::new());

/// The groups one home started, each held until it is shown empty.
pub(crate) struct Groups {
    budget: Option<u64>,
    grace: Duration,
    /// Shows a later process whether what this home started has ended.
    trail: Option<Arc<Trail>>,
    held: Mutex<Vec<Arc<Mutex<Group>>>>,
    /// Why a group this home started and let go of was not shown empty. Its freeze then reports
    /// the home's processes unknown.
    unproven: Mutex<Option<String>>,
}

/// A started producer's group leader, shared with the home that holds its group.
pub(crate) struct GroupLeader {
    group: Arc<Mutex<Group>>,
    waiter: Option<ExitWaiter>,
    pid: u32,
}

/// A started producer: its leader and its piped output.
pub(crate) struct Started {
    pub(crate) leader: GroupLeader,
    pub(crate) stdout: Option<ChildStdout>,
    pub(crate) stderr: Option<ChildStderr>,
}

impl Groups {
    /// Groups policed to `budget` each, whose trees may outlive their leaders by `grace`.
    pub(crate) fn new(budget: Option<u64>, grace: Duration) -> Self {
        Self {
            budget,
            grace,
            trail: None,
            held: Mutex::new(Vec::new()),
            unproven: Mutex::new(None),
        }
    }

    /// Notes what these groups run in `trail`.
    pub(crate) fn noted_in(mut self, trail: Option<Arc<Trail>>) -> Self {
        self.trail = trail;
        self
    }

    /// Starts the producer as the leader of a new group inside the queue's final check: the spawn is
    /// what that check authorizes, so a refused check starts nothing. Once started, the leader's ID
    /// goes to the gate's `placed`; a failure there ends the group again.
    pub(crate) fn start(
        &self,
        composed: &Composed,
        cwd: &Path,
        gate: &mut Gate<'_>,
    ) -> fastgate_diag::Result<Started> {
        let mut command = command(composed, cwd)?;
        if let Some(trail) = &self.trail {
            command.stdin(trail.input().map_err(|e| cannot_note(&e.to_string()))?);
        }
        refuse_if_stopped(gate.deadline)?;
        let mut started: Option<Group> = None;
        let budget = self.budget;
        let deadline = gate.deadline;
        let mut spawn = || -> fastgate_diag::Result<()> {
            refuse_if_stopped(deadline)?;
            let group = Group::spawn(&mut command, budget).map_err(|e| {
                if let Some(unread) = e.get_ref().and_then(|e| e.downcast_ref::<Unread>()) {
                    self.unprove(&unread.0);
                }
                crate::producer::texts::start_fault(&composed.words[0], &e)
            })?;
            started = Some(group);
            Ok(())
        };
        let authorized = match gate.check {
            Some(check) => check(WorkPhase::Handoff, deadline, &mut spawn),
            None => spawn(),
        };
        let placed = match (authorized, started) {
            (Ok(()), Some(mut group)) => {
                let ledger = self.trail.as_ref().map(|trail| trail.ledger(group.id()));
                if let Some(Err(why)) = ledger.map(|ledger| group.keep_ledger(ledger)) {
                    self.abandon(group);
                    return Err(cannot_note(&why));
                }
                group
            }
            (Ok(()), None) => {
                return Err(Diagnostic::error(
                    &code::CANNOT_START,
                    "the queue's final check passed without authorizing the start",
                )
                .boxed());
            }
            (Err(why), started) => {
                if let Some(group) = started {
                    self.abandon(group);
                }
                return Err(why);
            }
        };
        self.hold(placed, gate)
    }

    /// Takes the started group's streams, tells the gate where it was placed, and keeps it.
    fn hold(&self, mut group: Group, gate: &mut Gate<'_>) -> fastgate_diag::Result<Started> {
        let pid = group.id();
        let (stdout, stderr) = match group.child_mut() {
            Some(child) => (child.stdout.take(), child.stderr.take()),
            None => (None, None),
        };
        if let Err(e) = (gate.placed)(pid) {
            self.abandon(group);
            return Err(Diagnostic::error(
                &code::CANNOT_START,
                format!("producer {pid} could not be recorded: {e}"),
            )
            .boxed());
        }
        let waiter = ExitWaiter::new(group.leader()).ok();
        let group = Arc::new(Mutex::new(group));
        lock(&self.held).push(Arc::clone(&group));
        let mut live = lock(&LIVE);
        live.retain(|held| held.strong_count() > 0);
        live.push(Arc::downgrade(&group));
        Ok(Started {
            leader: GroupLeader { group, waiter, pid },
            stdout,
            stderr,
        })
    }

    /// Ends a group that must not run, and blocks later starts when it cannot be shown empty.
    fn abandon(&self, mut group: Group) {
        let _ = group.stop(StopStep::Hard);
        if !matches!(group.retire(Instant::now() + AFTER_KILL), Ok(Ok(()))) {
            self.unprove("a group that was not allowed to run could not be shown empty");
        }
    }

    /// Records that a group this home let go of was not shown empty, and blocks later starts.
    fn unprove(&self, why: &str) {
        owned::block_launches();
        lock(&self.unproven).get_or_insert_with(|| why.to_owned());
    }

    /// Freezes, then kills, every group this home started and every member each one tracked.
    pub(crate) fn kill(&self) -> Result<(), String> {
        let mut faults = Vec::new();
        for group in lock(&self.held).iter() {
            if let Err(why) = lock(group).stop(StopStep::Hard) {
                faults.push(why);
            }
        }
        if faults.is_empty() {
            Ok(())
        } else {
            Err(faults.join("; "))
        }
    }

    /// Sends `SIGTERM` once to each held group's leader process alone, leaving descendant groups
    /// for the leader to notify once. Returns an error if any leader could not be signalled.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn signal_leaders_polite(&self) -> Result<(), String> {
        let mut faults = Vec::new();
        for group in lock(&self.held).iter() {
            if let Err(why) = lock(group).signal_leader_polite() {
                faults.push(why);
            }
        }
        if faults.is_empty() {
            Ok(())
        } else {
            Err(faults.join("; "))
        }
    }

    /// Asks every group this home started to end, then ends hard what is not shown empty within
    /// `grace`.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(crate) fn end(&self, grace: Duration) -> Result<(), String> {
        let held = lock(&self.held).clone();
        end_groups(&held, [grace; 2])
    }

    /// Waits out the grace for each group to show empty, kills what is left, and reaps each
    /// leader only once its group's census shows it empty. A group still in doubt keeps its leader
    /// unreaped and makes the whole retirement unknown.
    pub(crate) fn retire(&self, exited: Vec<crate::producer::Exited>) -> Retired {
        self.retire_within(exited, self.grace)
    }

    /// As [`Groups::retire`], bounded by `grace` instead of the home's default retirement grace.
    pub(crate) fn retire_within(
        &self,
        exited: Vec<crate::producer::Exited>,
        grace: Duration,
    ) -> Retired {
        let mut fault = lock(&self.unproven).clone();
        let mut retire = if fault.is_some() {
            Retire::Unknown
        } else {
            Retire::Clean
        };
        let held = std::mem::take(&mut *lock(&self.held));
        for group in held {
            let (one, why) = retire_group(&mut lock(&group), grace);
            retire = worse(retire, one);
            if fault.is_none() {
                fault = why;
            }
        }
        for leader in exited {
            if let Err(why) = crate::producer::reap(leader) {
                retire = Retire::Unknown;
                fault.get_or_insert(why);
            }
        }
        if retire == Retire::Unknown {
            owned::block_launches();
        }
        Retired { retire, fault }
    }

    /// The largest summed footprint any group sampled, a lower bound of the true peak.
    pub(crate) fn peak(&self) -> Option<u64> {
        lock(&self.held)
            .iter()
            .filter_map(|group| lock(group).watch().peak())
            .max()
    }
}

/// Asks every group any home of this process holds to end, then ends hard what is not shown empty
/// within its grace, the second one when another fastgate leads a group and passes the stop on: the
/// stop a signal asks of the whole process.
#[cfg(target_os = "macos")]
pub(crate) fn end_all(graces: [Duration; 2]) -> Result<(), String> {
    end_groups(&live(), graces)
}

/// The groups the homes of this process still hold.
fn live() -> Vec<Arc<Mutex<Group>>> {
    lock(&LIVE).iter().filter_map(Weak::upgrade).collect()
}

/// Asks each group to end, waits up to the grace for each to show empty, stops the rest hard and
/// waits for those too. Ok only once every group was shown empty.
fn end_groups(
    groups: &[Arc<Mutex<Group>>],
    [grace, passed_on]: [Duration; 2],
) -> Result<(), String> {
    let mut faults = Vec::new();
    let mut grace = grace;
    for group in groups {
        let mut group = lock(group);
        if group.passes_a_stop_on {
            grace = passed_on;
        }
        if let Err(why) = group.ask() {
            faults.push(why);
        }
    }
    let left = wait_empty(groups, Instant::now() + grace);
    for group in &left {
        if let Err(why) = lock(group).stop(StopStep::Hard) {
            faults.push(why);
        }
    }
    let left = wait_empty(&left, Instant::now() + AFTER_KILL);
    if !left.is_empty() {
        faults.push(format!("{} group(s) were not shown empty", left.len()));
    }
    if faults.is_empty() {
        Ok(())
    } else {
        Err(faults.join("; "))
    }
}

/// The groups not shown empty by `deadline`, each followed as it is counted. On macOS, waits on a
/// kqueue (`EVFILT_PROC` `NOTE_EXIT` / `NOTE_FORK`) for every live member instead of polling.
fn wait_empty(groups: &[Arc<Mutex<Group>>], deadline: Instant) -> Vec<Arc<Mutex<Group>>> {
    #[cfg(target_os = "macos")]
    let queue: Option<Box<dyn ForkEvents>> = super::events::Kqueue::new()
        .ok()
        .map(|queue| Box::new(queue) as Box<dyn ForkEvents>);
    #[cfg(not(target_os = "macos"))]
    let queue: Option<Box<dyn ForkEvents>> = None;
    wait_empty_with(groups, deadline, queue)
}

fn wait_empty_with(
    groups: &[Arc<Mutex<Group>>],
    deadline: Instant,
    mut queue: Option<Box<dyn ForkEvents>>,
) -> Vec<Arc<Mutex<Group>>> {
    let mut left: Vec<_> = groups.to_vec();
    let mut watched = BTreeMap::new();
    loop {
        retain_non_empty(&mut left);
        if left.is_empty() {
            return left;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return left;
        }
        if let Some(events) = queue.as_deref_mut() {
            match sync_group_watches(events, &left, &mut watched) {
                Ok(true) => continue,
                Ok(false) => match events.wait(remaining) {
                    Ok(_) => continue,
                    Err(_) => queue = None,
                },
                Err(_) => queue = None,
            }
        }
        std::thread::sleep(remaining.min(FOLLOW));
    }
}

fn retain_non_empty(left: &mut Vec<Arc<Mutex<Group>>>) {
    left.retain(|group| {
        let mut group = lock(group);
        let _ = group.try_wait();
        // What it cannot ask is ended hard once the grace is over.
        let _ = group.ask_rest();
        !matches!(group.census(), crate::isolation::handle::Census::Empty(_))
    });
}

fn sync_group_watches(
    events: &mut dyn ForkEvents,
    groups: &[Arc<Mutex<Group>>],
    watched: &mut BTreeMap<u32, Identity>,
) -> Result<bool, String> {
    let mut added = false;
    for group in groups {
        let group = lock(group);
        for member in group.watch().tracker().unended() {
            if watched.get(&member.pid) == Some(&member) {
                continue;
            }
            events.watch(member.pid)?;
            watched.insert(member.pid, member);
            added = true;
        }
    }
    Ok(added)
}

fn retire_group(group: &mut Group, grace: Duration) -> (Retire, Option<String>) {
    match group.retire(Instant::now() + grace) {
        Ok(Ok(())) => return (Retire::Clean, None),
        Ok(Err(_)) => {}
        Err(e) => return (Retire::Unknown, Some(e.to_string())),
    }
    if let Err(why) = group.stop(StopStep::Hard) {
        return (Retire::Unknown, Some(why));
    }
    match group.retire(Instant::now() + AFTER_KILL) {
        Ok(Ok(())) => (Retire::Killed, None),
        Ok(Err(why)) => (Retire::Unknown, Some(why)),
        Err(e) => (Retire::Unknown, Some(e.to_string())),
    }
}

fn worse(a: Retire, b: Retire) -> Retire {
    let rank = |r| match r {
        Retire::Clean => 0,
        Retire::Killed => 1,
        Retire::Unknown => 2,
    };
    if rank(b) > rank(a) { b } else { a }
}

fn cannot_note(why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::CANNOT_START,
        format!("what a command starts cannot be noted: {why}"),
    )
    .boxed()
}

fn refuse_if_stopped(deadline: Option<Instant>) -> fastgate_diag::Result<()> {
    if owned::launches_blocked() {
        return Err(Diagnostic::error(
            &code::CANNOT_START,
            "an earlier producer's retirement could not be confirmed",
        )
        .boxed());
    }
    if owned::stopping() {
        return Err(Diagnostic::error(&code::INTERRUPTED, "fastgate is stopping").boxed());
    }
    if deadline.is_some_and(|at| Instant::now() >= at) {
        return Err(Diagnostic::error(
            &code::CANNOT_START,
            "the time cap expired before the producer could start",
        )
        .boxed());
    }
    Ok(())
}

/// The producer's command: its argv from its folder, its standard input empty and its output
/// piped. No startup shell runs, so a variable whose name a shell cannot export reaches it as it
/// is. An isolated producer gets only its named variables, its program found on fastgate's own
/// `PATH` first, so the cleared environment cannot change which program runs.
fn command(composed: &Composed, cwd: &Path) -> fastgate_diag::Result<Command> {
    let Some((program, args)) = composed.words.split_first() else {
        return Err(Diagnostic::error(&code::CANNOT_START, "the child has no executable").boxed());
    };
    let program = if composed.isolated {
        resolve(program, std::env::var_os("PATH"))
    } else {
        PathBuf::from(program)
    };
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if composed.isolated {
        command.env_clear();
    } else {
        for name in &composed.removed {
            command.env_remove(name);
        }
    }
    command.envs(
        composed
            .environment
            .iter()
            .map(|(name, value)| (name, value)),
    );
    Ok(command)
}

/// `program` as found on `path` when it names no folder, else as it is.
pub(crate) fn resolve(program: &str, path: Option<OsString>) -> PathBuf {
    if program.contains('/') {
        return PathBuf::from(program);
    }
    path.iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(program))
        .find(|candidate| fastgate_base::executable::is_executable(candidate))
        .unwrap_or_else(|| PathBuf::from(program))
}

impl GroupLeader {
    pub(crate) fn id(&self) -> u32 {
        self.pid
    }

    /// Blocks until the leader exited, following its group meanwhile, and leaves it unreaped: its
    /// group keeps it until a census shows the group empty.
    pub(crate) fn wait_ended(&self) -> Result<Ending, String> {
        loop {
            if let Some(status) = lock(&self.group)
                .try_wait()
                .map_err(|e| format!("the child's exit could not be seen: {e}"))?
            {
                return Ok(ending(status));
            }
            let wake = Instant::now() + FOLLOW;
            match &self.waiter {
                Some(waiter) => {
                    waiter
                        .wait(wake)
                        .map_err(|e| format!("the child's exit could not be seen: {e}"))?;
                }
                None => std::thread::sleep(FOLLOW),
            }
        }
    }

    /// Releases the leader. Its group reaps it once a census shows the group empty; a leader whose
    /// group still holds a process is never reaped here.
    pub(crate) fn reap(self) -> Result<(), String> {
        let mut group = lock(&self.group);
        match group.retire(Instant::now()) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(why)) => Err(format!(
                "the leader {} was kept, because its group was not shown empty: {why}",
                self.pid
            )),
            Err(e) => Err(format!("the leader {} could not be reaped: {e}", self.pid)),
        }
    }
}

fn ending(status: ExitStatus) -> Ending {
    use std::os::unix::process::ExitStatusExt;
    match (status.code(), status.signal()) {
        (Some(code), _) => Ending::Exited(code),
        (None, Some(signal)) => Ending::Signaled(signal),
        (None, None) => Ending::Exited(-1),
    }
}

/// Whether `pid` is a child of this process that has ended and not been reaped.
#[cfg(test)]
pub(crate) fn unreaped(pid: u32) -> bool {
    use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
    let Some(pid) = Pid::from_raw(pid as i32) else {
        return false;
    };
    let flags = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    matches!(waitid(WaitId::Pid(pid), flags), Ok(Some(_)))
}

#[cfg(test)]
mod tests;
