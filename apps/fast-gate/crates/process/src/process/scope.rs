//! The run's cgroups: one transient systemd user slice for the whole run, with swap off, and inside
//! it one slice per target, each child of the target in a scope of its own. The run's slice makes
//! swap off hold for everything below it, because cgroup v2 applies an ancestor's `memory.swap.max`
//! to every descendant. A wrapper that starts its own scope in `FASTGATE_SLICE` is covered too.
//! Under a queue lease, these slices inherit the owning run's memory limits.
//!
//! A target's slice gives the peak memory of its whole process tree, tells when the tree has
//! retired, and kills it. Stopping the run's slice stops every slice below it.

use super::manager::{self, command as manager_command};
use crate::cgroup;
use crate::client;
use rustix::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The variable that names the target's slice to every child, so a wrapper can put its own scope
/// in it.
pub const SLICE_ENV: &str = "FASTGATE_SLICE";

mod claim;
pub(crate) mod fault;
pub mod name;
mod retire_unit;
mod target_io;
pub use claim::SliceClaim;
use claim::{Identity, Observed};
use retire_unit::stop_object;
pub use retire_unit::{
    RetirementError, RetirementStage, StopSubmitted, retire_invocation, retire_invocation_unless,
    stop_outcome,
};

/// The run's own slice, the parent of every target's.
#[derive(Clone, Debug)]
pub struct RunSlice {
    pub name: String,
    pub dir: PathBuf,
    claim: SliceClaim,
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
    pub fn start(
        run_id: &str,
        parent: Option<&Path>,
        record: impl Fn(&SliceClaim) -> Result<(), String>,
    ) -> Result<Self, StartFailure> {
        Self::start_until(run_id, parent, client::default_deadline(), record)
    }

    pub fn start_until(
        run_id: &str,
        parent: Option<&Path>,
        deadline: Instant,
        record: impl Fn(&SliceClaim) -> Result<(), String>,
    ) -> Result<Self, StartFailure> {
        let manager = manager::guarded_until(deadline).map_err(StartFailure::Unsubmitted)?;
        Self::start_guarded(run_id, parent, manager, record)
    }

    pub(super) fn start_guarded(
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
        start_transient(&slice.claim, deadline)?;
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
        let claim = SliceClaim::new(&name, Some(run_id)).map_err(StartFailure::Unsubmitted)?;
        record(&claim).map_err(StartFailure::Unsubmitted)?;
        Ok(Self {
            dir,
            name,
            claim,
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
        if wait_until(deadline, Duration::from_millis(2), || {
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

    /// The slice of the run's `index`th target or step, inside this one.
    pub fn target(&self, index: usize) -> Slice {
        self.child(&index.to_string())
    }

    /// One part of a target, with a separate memory peak and scope names.
    pub fn part(&self, target: usize, part: usize) -> Slice {
        self.child(&format!("{target}p{part}"))
    }

    fn child(&self, suffix: &str) -> Slice {
        let name = target_unit(&self.name, suffix);
        let logical = format!("{}/{suffix}", self.claim.logical().unwrap_or(&self.name));
        Slice {
            dir: self.dir.join(&name),
            name,
            logical,
            scopes: AtomicU32::new(0),
            parent: self.pin.clone(),
            activation: OnceLock::new(),
            retirement: OnceLock::new(),
        }
    }

    /// Stops the verified activation and waits for its original cgroup to retire.
    pub fn stop(&self) -> Result<(), String> {
        self.stop_until(client::default_deadline())
    }

    /// Try cleanup within the owning operation's deadline. On failure the claim remains valid.
    pub fn stop_until(&self, deadline: Instant) -> Result<(), String> {
        if Instant::now() >= deadline {
            return Err("the runner slice stop deadline elapsed".into());
        }
        self.stop_with(deadline, |object, pin| stop_object(object, pin, deadline))
    }

    fn stop_with(
        &self,
        deadline: Instant,
        stop: impl FnOnce(&str, &OwnedFd) -> Result<(), String>,
    ) -> Result<(), String> {
        self.claim
            .recover(&self.dir, deadline, stop)
            .map_err(|fault| fault.why)
    }
}

/// The root of the cgroup v2 tree.
const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// The exit of a child that refused to start its work, because it could not see itself under its
/// slice with swap off.
pub const REFUSED_EXIT: i32 = 125;

mod start;
use start::{Descriptors, Environment, check_script, start_transient, wait_script};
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

pub fn start_prefix(
    slice: Option<&Slice>,
    marker: &Path,
    names: &[&str],
) -> Result<Vec<String>, String> {
    start_prefix_with(slice, marker, names, false, &[])
}

/// Starts a producer with only the explicitly carried variables exported.
pub fn start_isolated_prefix(
    slice: Option<&Slice>,
    marker: &Path,
    names: &[&str],
) -> Result<Vec<String>, String> {
    start_prefix_with(slice, marker, names, true, &[])
}

/// Starts a recorded or sealed producer with a checked descriptor table and empty standard input.
pub fn start_recorded_prefix(
    slice: Option<&Slice>,
    marker: &Path,
    names: &[&str],
    isolated: bool,
) -> Result<Vec<String>, String> {
    start_with_environment(
        slice,
        marker,
        names,
        Environment {
            isolated,
            removed: &[],
            descriptors: Descriptors::NullInput,
        },
    )
}

/// Keep the ordinary three pipes and pass only the explicit environment through the guard.
pub fn start_explicit_prefix(
    slice: Option<&Slice>,
    marker: &Path,
    names: &[&str],
) -> Result<Vec<String>, String> {
    start_with_environment(
        slice,
        marker,
        names,
        Environment {
            isolated: true,
            removed: &[],
            descriptors: Descriptors::Pipes,
        },
    )
}

pub(super) fn start_prefix_with(
    slice: Option<&Slice>,
    marker: &Path,
    names: &[&str],
    isolated: bool,
    removed: &[&str],
) -> Result<Vec<String>, String> {
    start_with_environment(
        slice,
        marker,
        names,
        Environment {
            isolated,
            removed,
            descriptors: Descriptors::Inherit,
        },
    )
}

fn start_with_environment(
    slice: Option<&Slice>,
    marker: &Path,
    names: &[&str],
    environment: Environment<'_>,
) -> Result<Vec<String>, String> {
    match slice {
        Some(slice) => slice.prefix_with(marker, names, environment, true),
        None => Ok(vec![
            "/bin/bash".into(),
            "-p".into(),
            "-c".into(),
            wait_script(names, environment)?,
            "fast-gate-start".into(),
            marker.to_string_lossy().into_owned(),
        ]),
    }
}

/// A target's slice.
#[derive(Debug)]
pub struct Slice {
    pub name: String,
    /// The slice's cgroup folder, which exists from the first child's start until the run's slice
    /// stops.
    dir: PathBuf,
    logical: String,
    scopes: AtomicU32,
    parent: Option<Arc<OwnedFd>>,
    activation: OnceLock<Result<RunSlice, String>>,
    retirement: OnceLock<Result<(), String>>,
}

impl Slice {
    /// The prefix that starts a command in a new scope of this slice, behind the check that
    /// leaves `marker` only once the scope is seen under this slice with swap off. The prefix
    /// runs with fast-gate's own environment, so no setting of the target's can change what the
    /// check runs or reads; the check then sets each of `names` to the value [`guard_env`] gave
    /// it, last, just before the command.
    pub fn prefix(&self, marker: &Path, names: &[&str]) -> Result<Vec<String>, String> {
        self.prefix_with(marker, names, Environment::default(), false)
    }

    fn prefix_with(
        &self,
        marker: &Path,
        names: &[&str],
        environment: Environment<'_>,
        collect: bool,
    ) -> Result<Vec<String>, String> {
        name::check(&self.name, &self.logical)?;
        let n = self.scopes.fetch_add(1, Ordering::Relaxed);
        let unit = name::component('w', &format!("{}/{n}", self.name));
        let want = self.dir.strip_prefix(CGROUP_ROOT).map_or_else(
            |_| self.dir.to_string_lossy().into_owned(),
            |p| format!("/{}", p.to_string_lossy()),
        );
        let mut args = vec![
            "systemd-run".into(),
            "--user".into(),
            "--scope".into(),
            "--quiet".into(),
            "-p".into(),
            "OOMPolicy=kill".into(),
            "--expand-environment=no".into(),
            format!("--unit={unit}"),
            format!("--description=fast-gate {}", self.logical),
            format!("--slice={}", self.name),
            "--".into(),
            "bash".into(),
            "-p".into(),
            "-c".into(),
            check_script(names, environment)?,
            "fast-gate-guard".into(),
            marker.to_string_lossy().into_owned(),
            CGROUP_ROOT.into(),
            want,
        ];
        if collect {
            args.insert(4, "--collect".into());
        }
        if io_available() {
            args.insert(4, "--property=IOAccounting=yes".into());
        }
        Ok(args)
    }

    /// The startup shell is still gated while the parent pins its direct scope and slice.
    pub fn producer_scope(&self, pid: u32, deadline: Option<Instant>) -> Result<PathBuf, String> {
        let proc = format!("/proc/{pid}/cgroup");
        let read = || {
            let text = std::fs::read_to_string(&proc).ok()?;
            let rel = text.lines().find_map(|line| line.strip_prefix("0::"))?;
            let dir = Path::new(CGROUP_ROOT).join(rel.trim_start_matches('/'));
            (dir.parent() == Some(&self.dir) && dir.extension().is_some_and(|ext| ext == "scope"))
                .then_some(dir)
        };
        let mut placed = None;
        let deadline = deadline.unwrap_or_else(client::default_deadline);
        wait_until(deadline, Duration::from_millis(2), || {
            placed = read();
            placed.is_some()
        });
        placed.ok_or_else(|| {
            format!(
                "producer {pid} did not enter a scope under {}",
                self.dir.display()
            )
        })
    }
}

/// The live user manager has an I/O controller it can enable for target scopes.
pub fn io_available() -> bool {
    io_state().unwrap_or(false)
}

/// Whether the user manager's cgroup delegates `io`, or why that could not be read, for a reader
/// that must not take an unread answer for "no".
pub fn io_state() -> Result<bool, String> {
    let dir = manager::manager_dir()?;
    let path = dir.join("cgroup.controllers");
    let controllers = std::fs::read_to_string(&path)
        .map_err(|e| format!("{} could not be read: {e}", path.display()))?;
    Ok(controllers.split_whitespace().any(|name| name == "io"))
}

fn target_unit(run: &str, suffix: &str) -> String {
    name::slice_unit(Some(run), &name::component('t', suffix))
}

/// Reads a target's kernel peak while its slice still belongs to this leased run.
pub fn leased_target_peak(lease: &Path, run_id: &str, index: usize, parts: usize) -> Option<u64> {
    let parent = lease.file_name()?.to_str()?;
    let unit = name::slice_unit(Some(parent), &name::component('r', run_id));
    let root = lease.join(&unit);
    // Parts run one at a time in sibling slices. The highest part peak is the target's peak.
    std::iter::once(index.to_string())
        .chain((0..parts).map(|part| format!("{index}p{part}")))
        .filter_map(|suffix| {
            read_number(&root.join(target_unit(&unit, &suffix)).join("memory.peak"))
        })
        .max()
}

/// Retires the slice a scratch `record` names, or says why not and what kind of reason it is.
pub(crate) fn recover(run: &str, record: &str) -> Result<(), fault::Fault> {
    let deadline = client::default_deadline();
    recover_with(run, record, deadline, |object, pin| {
        stop_object(object, pin, deadline)
    })
}

fn recover_with(
    run: &str,
    record: &str,
    deadline: Instant,
    stop: impl FnOnce(&str, &OwnedFd) -> Result<(), String>,
) -> Result<(), fault::Fault> {
    use fault::{Fault, Kind};
    let unchecked = |why: &str| Fault::new(Kind::Unchecked, why);
    let claim: SliceClaim = serde_json::from_str(record)
        .map_err(|_| unchecked("scratch has no verified runner slice ownership claim"))?;
    let name = claim.name();
    let own = match claim.logical() {
        Some(logical) if logical == run => name::slice_unit(None, &name::component('r', run)),
        None => format!("fastgate_{}.slice", clean(run)),
        Some(_) => return Err(unchecked("scratch contains a claim for another run")),
    };
    let manager = manager::manager_dir().map_err(|why| Fault::new(Kind::Unchecked, why))?;
    if name == own {
        return claim.recover(&manager.join(name), deadline, stop);
    }
    // A name this fast-gate cannot address came from an older build; it is never looked up.
    let parent = addressable_parent(name, &own)
        .ok_or_else(|| Fault::new(Kind::OldShape, "scratch contains an invalid scope name"))?;
    let mut dir = manager;
    for (index, byte) in parent.bytes().enumerate() {
        if byte == b'-' {
            dir.push(format!("{}.slice", &parent[..index]));
        }
    }
    dir.push(format!("{parent}.slice"));
    claim.recover(&dir.join(name), deadline, stop)
}

/// The parent of slice `name` when it is `own` nested under a slice this fast-gate makes: a legacy
/// `fastgate_` slice or a queue component.
fn addressable_parent<'a>(name: &'a str, own: &str) -> Option<&'a str> {
    name.strip_suffix(&format!("-{own}")).filter(|stem| {
        stem.split('-').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        }) && stem
            .rsplit('-')
            .next()
            .is_some_and(|p| p.starts_with("fastgate_") || name::is_component(p, 'q'))
    })
}

fn missing(dir: &Path) -> bool {
    matches!(std::fs::symlink_metadata(dir), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

fn clean(run_id: &str) -> String {
    run_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Polls `done` every 20 ms until it holds or `limit` passes; whether it held.
pub fn wait(limit: Duration, done: impl FnMut() -> bool) -> bool {
    wait_until(Instant::now() + limit, Duration::from_millis(20), done)
}

/// Polls `done` every `step` until it holds or the deadline passes.
pub(super) fn wait_until(
    deadline: Instant,
    step: Duration,
    mut done: impl FnMut() -> bool,
) -> bool {
    loop {
        if done() {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        std::thread::sleep(step.min(remaining));
    }
}

fn read_number(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests;
