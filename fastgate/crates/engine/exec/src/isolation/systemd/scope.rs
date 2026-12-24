//! The run's cgroups: one transient systemd user slice per target, each child of the target in a
//! scope of its own, all inside one slice with swap off. That is the slice of the run's lease when
//! the run is the lease's own command, and otherwise a slice for the whole run. It makes swap off
//! hold for everything below it, because cgroup v2 applies an ancestor's `memory.swap.max` to every
//! descendant. A wrapper that starts its own scope in `FASTGATE_SLICE` is covered too. Under a
//! queue lease, these slices inherit the lease's memory limits.
//!
//! A target's slice gives the peak memory of its whole process tree, tells when the tree has
//! retired, and kills it. Stopping a run's own slice stops every slice below it. In a lease's
//! slice the run stops each target's slice, and systemd does when the launcher's scope ends.

use crate::isolation::systemd::bus;
use crate::isolation::systemd::cgroup;
use crate::isolation::systemd::cgroup::manager;
use crate::isolation::systemd::client;
use rustix::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

mod claim;
pub(crate) mod fault;
mod home;
mod invocation_path;
pub mod io_accounting;
pub use crate::isolation::unit_name as name;
mod recover;
mod retire_unit;
mod target_io;
pub use crate::isolation::outcome::{RetirementError, RetirementStage};
pub use claim::SliceClaim;
use claim::{Identity, Observed};
pub use home::{LeaseHome, RunHome};
pub(crate) use recover::recover;
#[cfg(test)]
use recover::recover_with;
use retire_unit::stop_object;
pub use retire_unit::{
    StopSubmitted, inactive_without_job, reset_failed_invocation, retire_invocation,
    retire_invocation_unless, stop_outcome,
};

/// The run's own slice, the parent of every target's.
#[derive(Clone, Debug)]
pub struct RunSlice {
    pub name: String,
    pub dir: PathBuf,
    claim: SliceClaim,
    bind_scope: Option<String>,
    pin: Option<Arc<OwnedFd>>,
}

/// Whether a failed start could have left a live or pending unit.
#[derive(Debug)]
pub enum StartFailure {
    Unsubmitted(String),
    Retired(String),
    Uncertain(String),
}

impl RunSlice {
    /// Checks the manager, records ownership, and submits one guarded slice.
    pub fn start_until(
        run_id: &str,
        parent: Option<&Path>,
        deadline: Instant,
        record: impl Fn(&SliceClaim) -> Result<(), String>,
    ) -> Result<Self, StartFailure> {
        let _scope_start = fastgate_base::trace::span("scope_start");
        let manager = manager::guarded_until(deadline).map_err(StartFailure::Unsubmitted)?;
        Self::start_guarded(run_id, parent, manager, record)
    }

    pub(crate) fn start_guarded(
        run_id: &str,
        parent: Option<&Path>,
        manager: manager::GuardedManager,
        record: impl Fn(&SliceClaim) -> Result<(), String>,
    ) -> Result<Self, StartFailure> {
        let deadline = manager.deadline;
        Self::prepared(run_id, parent, || Ok(manager.dir), &record)?.activate(deadline, record)
    }

    fn activate(
        mut self,
        deadline: Instant,
        record: impl FnOnce(&SliceClaim) -> Result<(), String>,
    ) -> Result<Self, StartFailure> {
        let slice = &mut self;
        start_transient(&slice.claim, slice.bind_scope.as_deref(), deadline)?;
        let confirmed = slice.confirm(deadline).and_then(|(pin, identity)| {
            slice.claim.bind(identity);
            slice.pin = Some(Arc::new(pin));
            record(&slice.claim)
        });
        if let Err(why) = confirmed {
            return Err(match slice.stop_until(deadline) {
                Ok(()) => StartFailure::Retired(why),
                Err(cleanup) => StartFailure::Uncertain(format!("{why}; cleanup: {cleanup}")),
            });
        }
        Ok(self)
    }

    fn prepared(
        run_id: &str,
        parent: Option<&Path>,
        manager: impl FnOnce() -> Result<PathBuf, String>,
        record: impl FnOnce(&SliceClaim) -> Result<(), String>,
    ) -> Result<Self, StartFailure> {
        let manager = manager().map_err(StartFailure::Unsubmitted)?;
        let id = name::component('r', run_id);
        let (name, dir) = match parent {
            Some(parent) => {
                let stem = parent
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| n.strip_suffix(".slice"))
                    .filter(|_| parent.starts_with(&manager))
                    .ok_or_else(|| {
                        StartFailure::Unsubmitted("the queue slice is invalid".into())
                    })?;
                let name = name::slice_unit(Some(stem), &id);
                (name.clone(), parent.join(name))
            }
            None => {
                let name = name::slice_unit(None, &id);
                (name.clone(), manager.join(name))
            }
        };
        let claim = SliceClaim::new(&name, run_id).map_err(StartFailure::Unsubmitted)?;
        record(&claim).map_err(StartFailure::Unsubmitted)?;
        Ok(Self {
            dir,
            name,
            claim,
            bind_scope: launcher_scope(parent),
            pin: None,
        })
    }

    /// The slice exists and its `memory.swap.max` reads 0.
    fn confirm(&self, deadline: Instant) -> Result<(OwnedFd, Identity), String> {
        // The folder can appear before systemd writes the slice's limits, so the limit is read
        // until it holds; a read every 2 ms keeps the wait short.
        let path = self.dir.join("memory.swap.max");
        let read = || {
            let path = path.clone();
            cgroup::within(deadline, move || std::fs::read_to_string(path))
                .map(|v| v.trim().to_owned())
        };
        if crate::isolation::poll::wait_until(deadline, Duration::from_millis(2), || {
            read().is_ok_and(|v| v == "0")
        }) {
            return match self.claim.observe(&self.dir, deadline)? {
                Observed::Bound(pin, identity) => Ok((pin, identity)),
                Observed::Absent => Err("the runner slice did not realize its ownership".into()),
            };
        }
        Err(match read() {
            Ok(v) => format!("swap is not off: {} reads `{v}`", path.display()),
            Err(e) => format!("{} could not be read: {e}", path.display()),
        })
    }

    /// The slice of run `run_id` inside the queue slice `parent` under the manager folder
    /// `manager`, named as a real one is but never started, so a test can compose the exact words
    /// its targets start with.
    #[cfg(any(test, feature = "test-scratch"))]
    pub fn fixture(run_id: &str, parent: &str, manager: &Path) -> Self {
        let name = name::slice_unit(Some(parent), &name::component('r', run_id));
        Self {
            dir: manager.join(format!("{parent}.slice")).join(&name),
            claim: SliceClaim::new(&name, run_id).expect("a fixture claim"),
            bind_scope: None,
            pin: None,
            name,
        }
    }

    /// The ownership claim the run's scratch records for this slice.
    pub(crate) fn claim(&self) -> &SliceClaim {
        &self.claim
    }

    /// The pinned cgroup directory of a confirmed slice activation.
    pub(crate) fn pin(&self) -> Option<&Arc<OwnedFd>> {
        self.pin.as_ref()
    }

    /// The slice of the run's `index`th target or step, inside this one.
    pub fn target(&self, index: usize) -> Slice {
        self.child(&index.to_string())
    }

    /// One part of a target, with a separate memory peak and scope names.
    pub fn part(&self, target: usize, part: usize) -> Slice {
        self.child(&format!("{target}p{part}"))
    }

    fn child(&self, suffix: &str) -> Slice {
        Slice::new(
            target_unit(&self.name, suffix),
            &self.dir,
            format!("{}/{suffix}", self.claim.logical()),
            self.pin.clone(),
        )
    }

    /// Stops the verified activation and waits for its original cgroup to retire.
    pub fn stop(&self) -> Result<(), String> {
        self.stop_until(client::default_deadline())
    }

    /// Try cleanup within the owning operation's deadline. On failure the claim remains valid.
    pub fn stop_until(&self, deadline: Instant) -> Result<(), String> {
        let _retire = fastgate_base::trace::span("scope_retire");
        if Instant::now() >= deadline {
            return Err("the runner slice stop deadline elapsed".into());
        }
        self.stop_with(deadline, retire_unit::stop_runner)
    }

    fn stop_with(
        &self,
        deadline: Instant,
        stop: impl FnOnce(&str, &OwnedFd, Instant) -> Result<(), RetirementError>,
    ) -> Result<(), String> {
        // A confirmed start bound this pin to this invocation. An interrupted start must
        // still prove ownership through the manager before it can stop anything.
        if let (Some(pin), Some(invocation)) = (&self.pin, self.claim.invocation()) {
            return self.claim.stop_bound(pin, invocation, deadline, stop);
        }
        self.claim
            .recover(&self.dir, deadline, stop_object)
            .map_err(|fault| fault.why)
    }
}

/// The sibling launcher scope directly under `parent` that holds this coordinator, when `parent`
/// is a fastgate lease slice and this process sits in that lease's own launcher scope. Binding the
/// transient runner slice to that scope lets systemd stop all target scopes if the launcher scope
/// empties unexpectedly (such as after a direct SIGKILL).
fn launcher_scope(parent: Option<&Path>) -> Option<String> {
    launcher_scope_in(parent?, cgroup::own().ok()?.as_path())
}

fn launcher_scope_in(parent: &Path, own: &Path) -> Option<String> {
    let lease = super::lease::Slice::from_dir(parent)?;
    (own.parent() == Some(parent) && own.file_name() == Some(std::ffi::OsStr::new(&lease.scope)))
        .then_some(lease.scope)
}

use crate::isolation::systemd::cgroup::ROOT as CGROUP_ROOT;

mod start;
pub(crate) use start::{Environment, clear_isolated_command};
use start::{check_script, start_transient, wait_script};
pub use start::{valid_name, workload_observed};

/// The variables that carry `env`'s values through the guard's own programs to the command, under
/// names no program reads, in the order of `env`'s names in the prefix. The values never go on a
/// command line, because any user of the machine can read one.
pub fn guard_env(env: &[(String, String)]) -> Vec<(String, String)> {
    env.iter()
        .enumerate()
        .map(|(i, (_, v))| (format!("FASTGATE_GUARD_V_{i}"), v.clone()))
        .collect()
}

/// The guarded startup in `slice`, or the startup shell alone without one, with the environment
/// and descriptor policy of `environment`. The shell of a command in a slice must be given its
/// scope by [`Slice::start_scope`] before it is let go.
pub(crate) fn startup_prefix(
    slice: Option<&Slice>,
    marker: &Path,
    names: &[&str],
    environment: Environment<'_>,
) -> Result<Vec<String>, String> {
    match slice {
        Some(slice) => slice.prefix(marker, names, environment),
        None => Ok(vec![
            "/bin/bash".into(),
            "-p".into(),
            "-c".into(),
            wait_script(names, environment)?,
            "fastgate-start".into(),
            marker.to_string_lossy().into_owned(),
        ]),
    }
}

/// A target's slice.
#[derive(Debug)]
pub struct Slice {
    pub name: String,
    /// The slice's cgroup folder, which exists from the first child's start until the slice is
    /// retired or the run's slice stops.
    dir: PathBuf,
    logical: String,
    scopes: AtomicU32,
    parent: Option<Arc<OwnedFd>>,
    /// The scope this slice ends with, when no slice around it does.
    launcher: Option<String>,
    /// Where this slice is listed while it is live, when no slice around it stops it.
    made: Option<home::Made>,
    activation: OnceLock<Result<RunSlice, String>>,
    retirement: OnceLock<Result<(), String>>,
}

impl Slice {
    fn new(name: String, parent: &Path, logical: String, pin: Option<Arc<OwnedFd>>) -> Self {
        Self {
            dir: parent.join(&name),
            name,
            logical,
            scopes: AtomicU32::new(0),
            parent: pin,
            launcher: None,
            made: None,
            activation: OnceLock::new(),
            retirement: OnceLock::new(),
        }
    }

    /// The slice's cgroup folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The startup shell of a command in a scope of this slice. It waits until its parent lets it
    /// go, then leaves `marker` only once it is seen under this slice with swap off. The shell
    /// runs with fastgate's own environment, so no setting of the target's can change what the
    /// check runs or reads; the check then sets each of `names` to the value [`guard_env`] gave
    /// it, last, just before the command.
    fn prefix(
        &self,
        marker: &Path,
        names: &[&str],
        environment: Environment<'_>,
    ) -> Result<Vec<String>, String> {
        name::check(&self.name, &self.logical)?;
        let want = self.dir.strip_prefix(CGROUP_ROOT).map_or_else(
            |_| self.dir.to_string_lossy().into_owned(),
            |p| format!("/{}", p.to_string_lossy()),
        );
        Ok(vec![
            "bash".into(),
            "-p".into(),
            "-c".into(),
            check_script(names, environment)?,
            "fastgate-guard".into(),
            marker.to_string_lossy().into_owned(),
            CGROUP_ROOT.into(),
            want,
        ])
    }

    /// The name of a scope that no other command of this slice has.
    fn next_scope(&self) -> String {
        let n = self.scopes.fetch_add(1, Ordering::Relaxed);
        name::component('w', &format!("{}/{n}", self.name)) + ".scope"
    }

    /// Makes this slice where it is missing and puts the child `pid` in a new scope of it, as
    /// [`Slice::start_scope`] does.
    ///
    /// systemd gets [`PLACEMENT`] for both together, whatever the command's own limit is: a short one
    /// would end commands that were never late, and with a long one a start job that fails after
    /// systemd took the call would be waited for, because it is reported to nobody.
    pub(crate) fn place(&self, pid: u32) -> Result<PathBuf, String> {
        self.place_until(pid, Instant::now() + PLACEMENT)
    }

    fn place_until(&self, pid: u32, deadline: Instant) -> Result<PathBuf, String> {
        self.prepare(deadline)?;
        self.start_scope(pid, deadline)
    }

    /// Puts this process's child `pid`, a startup shell that nobody let go yet, in a new scope of
    /// this slice, and returns the scope's folder once the shell is in it. The scope is set to end
    /// as a whole when the kernel kills one of its processes for memory, before the gate opens,
    /// because it starts with `OOMPolicy=continue`, and this process watches it. After an error
    /// the child must be killed, because it has no scope.
    fn start_scope(&self, pid: u32, deadline: Instant) -> Result<PathBuf, String> {
        self.not_retired()?;
        let early = || format!("producer {pid} ended before it entered a scope");
        if ended(pid) {
            return Err(early());
        }
        let unit = self.next_scope();
        let description = format!("fastgate {}", self.logical);
        let properties = self.scope_properties(&description, pid, io_available());
        bus::start_unit(&unit, properties, deadline).map_err(|why| match ended(pid) {
            true => format!("{}: {why}", early()),
            false => format!("systemd did not start a scope for producer {pid}: {why}"),
        })?;
        let scope = self.dir.join(&unit);
        let mut over = false;
        // A cgroup that cannot be read is only not placed yet, until the deadline.
        let placed = crate::isolation::poll::wait_until(deadline, Duration::from_millis(2), || {
            let placed = cgroup::of_process(pid).is_ok_and(|dir| dir == scope);
            over = !placed && ended(pid);
            placed || over
        });
        if over {
            return Err(early());
        }
        if !placed {
            return Err(format!(
                "producer {pid} did not enter its scope {}",
                scope.display()
            ));
        }
        super::scope_kills::end_whole(&scope, deadline)?;
        Ok(scope)
    }

    fn scope_properties<'a>(
        &'a self,
        description: &'a str,
        pid: u32,
        count_io: bool,
    ) -> bus::Properties<'a> {
        let mut properties = scope_properties(&self.name, description, pid, count_io);
        // The unit goes away when it ends, also after a failure, which this process reports.
        properties.push(("CollectMode", "inactive-or-failed".into()));
        properties
    }
}

/// How long systemd may take to make a run's slice, or a command's slice and its scope, and to put
/// the command in it. Under a very full machine this takes seconds; a target's own limit can be an
/// hour.
pub(in crate::isolation) const PLACEMENT: Duration = Duration::from_secs(20);

/// What every scope of fastgate's starts with, around the process `pid`: its slice, and a memory
/// kill that systemd leaves to fastgate.
pub(super) fn scope_properties<'a>(
    slice: &'a str,
    description: &'a str,
    pid: u32,
    count_io: bool,
) -> bus::Properties<'a> {
    let mut properties = vec![
        ("Description", description.into()),
        ("Slice", slice.into()),
        ("PIDs", vec![pid].into()),
        ("OOMPolicy", "continue".into()),
    ];
    if count_io {
        properties.push(("IOAccounting", true.into()));
    }
    properties
}

/// Whether this process's child `pid` has ended, also while nobody has reaped it.
pub(crate) fn ended(pid: u32) -> bool {
    match std::fs::read(fastgate_base::proc::stat_path(pid)) {
        Ok(stat) => fastgate_base::proc::Stat::parse_bytes(&stat)
            .is_some_and(|stat| matches!(stat.state(), Some("Z" | "X"))),
        Err(error) => fastgate_base::proc::vanished(&error),
    }
}

/// The live user manager has an I/O controller it can enable for target scopes.
pub fn io_available() -> bool {
    io_state().unwrap_or(false)
}

/// Whether the user manager's cgroup delegates `io`, or why that could not be read, for a reader
/// that must not take an unread answer for "no".
pub fn io_state() -> Result<bool, String> {
    match io_accounting::stand_in() {
        Some(host) => lists(&host.join("manager"), "io"),
        None => delegates("io"),
    }
}

/// Whether the user manager's cgroup delegates `cpu`, which holds a slice's CPU weight, or why
/// that could not be read.
pub fn cpu_state() -> Result<bool, String> {
    delegates("cpu")
}

/// Whether the user manager's memory controller can turn a slice's swap off: its cgroup has
/// `memory.swap.max` only when the kernel accounts swap. Why not, when that could not be read.
pub fn swap_state() -> Result<bool, String> {
    let path = manager::manager_dir()?.join("memory.swap.max");
    match std::fs::symlink_metadata(&path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

/// Whether the user manager's cgroup lists `controller` as one it has, or why that could not be
/// read.
fn delegates(controller: &str) -> Result<bool, String> {
    lists(
        &manager::manager_dir()?.join("cgroup.controllers"),
        controller,
    )
}

/// Whether the controller list in the file `path` has `controller`.
fn lists(path: &Path, controller: &str) -> Result<bool, String> {
    let controllers = std::fs::read_to_string(path)
        .map_err(|e| format!("{} could not be read: {e}", path.display()))?;
    Ok(controllers
        .split_whitespace()
        .any(|name| name == controller))
}

fn target_unit(run: &str, suffix: &str) -> String {
    name::slice_unit(Some(run), &name::component('t', suffix))
}

/// Reads a target's kernel peak while its slice still belongs to this leased run.
pub fn leased_target_peak(lease: &Path, run_id: &str, index: usize, parts: usize) -> Option<u64> {
    // Parts run one at a time in sibling slices. The highest part peak is the target's peak.
    std::iter::once(index.to_string())
        .chain((0..parts).map(|part| format!("{index}p{part}")))
        .filter_map(|suffix| home::target_dirs(lease, run_id, &suffix))
        .flatten()
        .filter_map(|dir| {
            let peak = std::fs::read_to_string(dir.join("memory.peak")).ok()?;
            fastgate_base::kernel_files::count(&peak)
        })
        .max()
}

fn missing(dir: &Path) -> bool {
    matches!(std::fs::symlink_metadata(dir), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

#[cfg(test)]
mod argv_snapshot;
#[cfg(test)]
mod late_stop_tests;
#[cfg(test)]
mod tests;
