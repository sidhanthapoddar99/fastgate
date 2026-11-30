//! The run's cgroups: one transient systemd user slice for the whole run, with swap off, and inside
//! it one slice per target, each child of the target in a scope of its own. The run's slice makes
//! swap off hold for everything below it, because cgroup v2 applies an ancestor's `memory.swap.max`
//! to every descendant. A wrapper that starts its own scope in `FASTGATE_SLICE` is covered too.
//! Under a queue lease, these slices inherit the owning run's memory limits.
//!
//! A target's slice gives the peak memory of its whole process tree, tells when the tree has
//! retired, and kills it. Stopping the run's slice stops every slice below it.

use super::manager;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// The variable that names the target's slice to every child, so a wrapper can put its own scope
/// in it.
pub const SLICE_ENV: &str = "FASTGATE_SLICE";

/// How long a new slice's folder may take to appear after systemd accepts the job.
const APPEAR: Duration = Duration::from_secs(10);

/// The run's own slice, the parent of every target's.
#[derive(Debug)]
pub struct RunSlice {
    pub name: String,
    pub dir: PathBuf,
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
        record: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<Self, StartFailure> {
        let slice = Self::prepared(
            run_id,
            parent,
            || {
                manager::available()?;
                manager::manager_dir()
            },
            record,
        )?;
        start_transient(&slice.name)?;
        if let Err(why) = slice.confirm() {
            return Err(match slice.stop() {
                Ok(()) => StartFailure::Retired(why),
                Err(cleanup) => StartFailure::Uncertain(format!("{why}; cleanup: {cleanup}")),
            });
        }
        Ok(slice)
    }

    fn prepared(
        run_id: &str,
        parent: Option<&Path>,
        manager: impl FnOnce() -> Result<PathBuf, String>,
        record: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<Self, StartFailure> {
        let manager = manager().map_err(StartFailure::Unsubmitted)?;
        let unit = run_slice_name(run_id);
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
                let name = format!("{stem}-{unit}");
                (name.clone(), parent.join(name))
            }
            None => (unit.clone(), manager.join(unit)),
        };
        record(&name).map_err(StartFailure::Unsubmitted)?;
        Ok(Self { dir, name })
    }

    /// The slice exists and its `memory.swap.max` reads 0.
    fn confirm(&self) -> Result<(), String> {
        // The folder can appear before systemd writes the slice's limits, so the limit is read
        // until it holds; a read every 2 ms keeps the wait short.
        let path = self.dir.join("memory.swap.max");
        let read = || std::fs::read_to_string(&path).map(|v| v.trim().to_owned());
        if wait_every(APPEAR, Duration::from_millis(2), || {
            read().is_ok_and(|v| v == "0")
        }) {
            return Ok(());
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
        let name = format!("{}-{suffix}.slice", self.name.trim_end_matches(".slice"));
        Slice {
            dir: self.dir.join(&name),
            name,
            scopes: AtomicU32::new(0),
        }
    }

    /// Kills every process below the slice at once.
    pub fn kill(&self) -> bool {
        kill_dir(&self.dir)
    }

    /// Stops the slice and every slice below it, so systemd removes their cgroups.
    pub fn stop(&self) -> Result<(), String> {
        stop_named(&self.name, &self.dir)
    }
}

/// Starts the transient slice `name` with swap off, in one D-Bus call, which leaves no drop-in
/// file behind and goes away when the slice stops.
fn start_transient(name: &str) -> Result<(), StartFailure> {
    let child = Command::new("busctl")
        .args([
            "--user",
            "--timeout=10s",
            "call",
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "StartTransientUnit",
            "ssa(sv)a(sa(sv))",
            name,
            "fail",
            "1",
            "MemorySwapMax",
            "t",
            "0",
            "0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| StartFailure::Unsubmitted(format!("`busctl` could not be started: {e}")))?;
    let out = child.wait_with_output().map_err(|e| {
        StartFailure::Uncertain(format!("could not read the slice start result: {e}"))
    })?;
    if out.status.success() {
        Ok(())
    } else {
        Err(StartFailure::Uncertain(format!(
            "`busctl --user` could not start slice {name}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// The root of the cgroup v2 tree.
const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// The exit of a child that refused to start its work, because it could not see itself under its
/// slice with swap off.
pub const REFUSED_EXIT: i32 = 125;

mod start;
use start::{Environment, check_script, wait_script};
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

/// Starts a recorded producer with a checked descriptor table and empty standard input.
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
            recorded: true,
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
            recorded: false,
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
    scopes: AtomicU32,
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
        let n = self.scopes.fetch_add(1, Ordering::Relaxed);
        let unit = self.name.trim_end_matches(".slice").replace('-', "_");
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
            format!("--unit={unit}_{n}"),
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
        let place_in = deadline.map_or(APPEAR, |end| {
            end.saturating_duration_since(Instant::now()).min(APPEAR)
        });
        wait_every(place_in, Duration::from_millis(2), || {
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

    /// The slice's cgroup folder, once a child has made it.
    pub fn locate(&self) -> Option<&Path> {
        self.dir.is_dir().then_some(self.dir.as_path())
    }

    /// The most memory the slice's processes held at once, in bytes.
    pub fn peak_bytes(&self) -> Option<u64> {
        read_number(&self.locate()?.join("memory.peak"))
    }

    /// Whether no process is left in the slice: its count reads 0, or its folder is known not to
    /// exist. A folder that cannot be looked at, or a count that cannot be read, is not retired.
    pub fn retired(&self) -> Result<bool, String> {
        emptied(&self.dir)
    }

    /// Kills every process in the slice.
    pub fn kill(&self) -> bool {
        kill_dir(&self.dir)
    }
}

/// Kills every process in the cgroup at `dir`.
fn kill_dir(dir: &Path) -> bool {
    std::fs::write(dir.join("cgroup.kill"), "1").is_ok()
}

pub fn run_slice_name(run: &str) -> String {
    format!("fastgate_{}.slice", clean(run))
}

/// Reads a target's kernel peak while its slice still belongs to this leased run.
pub fn leased_target_peak(lease: &Path, run_id: &str, index: usize, parts: usize) -> Option<u64> {
    let parent = lease.file_name()?.to_str()?.strip_suffix(".slice")?;
    let run = run_slice_name(run_id);
    let name = format!("{parent}-{}", run.strip_suffix(".slice")?);
    let root = lease.join(format!("{name}.slice"));
    // Parts run one at a time in sibling slices. The highest part peak is the target's peak.
    std::iter::once(index.to_string())
        .chain((0..parts).map(|part| format!("{index}p{part}")))
        .filter_map(|suffix| read_number(&root.join(format!("{name}-{suffix}.slice/memory.peak"))))
        .max()
}

pub(crate) fn recover(run: &str, name: &str) -> Result<(), String> {
    let own = run_slice_name(run);
    let manager = manager::manager_dir()?;
    if name == own {
        return stop_named(name, &manager.join(name));
    }
    let parent = name
        .strip_suffix(&format!("-{own}"))
        .filter(|stem| {
            stem.split('-').all(|part| {
                !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            }) && stem
                .rsplit('-')
                .next()
                .is_some_and(|p| p.starts_with("fastgate_"))
        })
        .ok_or("scratch contains an invalid scope name")?;
    let mut dir = manager;
    for (index, byte) in parent.bytes().enumerate() {
        if byte == b'-' {
            dir.push(format!("{}.slice", &parent[..index]));
        }
    }
    dir.push(format!("{parent}.slice"));
    stop_named(name, &dir.join(name))
}

fn systemctl(args: &[&str], name: &str) -> Result<(), String> {
    let mut cmd = Command::new("systemctl");
    let runtime = manager::runtime_dir();
    let bus = runtime.join("bus");
    if bus.exists() {
        // An orphan can be swept by a login with a different XDG runtime or bus address.
        cmd.env("XDG_RUNTIME_DIR", runtime).env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", bus.display()),
        );
    }
    let mut child = cmd
        .arg("--user")
        .args(args)
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("systemctl for {name}: {e}"))?;
    let mut status = Ok(None);
    wait(Duration::from_secs(5), || {
        status = child.try_wait();
        !matches!(status, Ok(None))
    });
    match status {
        Ok(Some(exit)) if exit.success() => Ok(()),
        Ok(Some(exit)) => Err(format!("systemctl for {name} {exit}")),
        Err(e) => Err(format!("systemctl for {name}: {e}")),
        Ok(None) => {
            let _ = child.kill();
            wait(Duration::from_secs(1), || {
                !matches!(child.try_wait(), Ok(None))
            });
            Err(format!("systemctl for {name} timed out"))
        }
    }
}

fn missing(dir: &Path) -> bool {
    matches!(std::fs::symlink_metadata(dir), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// Stops the run's slice, confirms that the kernel shows no processes, and preserves read errors.
pub fn stop_named(name: &str, dir: &Path) -> Result<(), String> {
    if missing(dir) {
        return Ok(());
    }
    stop_with(name, dir, systemctl)
}

fn stop_with(
    name: &str,
    dir: &Path,
    control: impl Fn(&[&str], &str) -> Result<(), String>,
) -> Result<(), String> {
    let initial = emptied(dir);
    let mut fault = initial.as_ref().err().cloned();
    if initial != Ok(true)
        && !kill_dir(dir)
        && let Err(why) = control(&["--kill-whom=all", "kill"], name)
    {
        fault.get_or_insert(why);
    }
    let stopped = control(&["--no-block", "stop"], name);
    let gone = wait(Duration::from_secs(5), || match emptied(dir) {
        Ok(gone) => gone,
        Err(why) => {
            fault.get_or_insert(why);
            false
        }
    });
    if let Some(why) = fault {
        return Err(why);
    }
    if !gone {
        return Err(format!(
            "processes remain below {} or could not be observed",
            dir.display()
        ));
    }
    if missing(dir) { Ok(()) } else { stopped }
}

/// Whether no process is left in the cgroup at `dir`: its count reads 0, or the folder is gone.
/// A count that cannot be read in a folder that is there is not empty.
fn emptied(dir: &Path) -> Result<bool, String> {
    let path = dir.join("pids.current");
    match std::fs::read_to_string(&path) {
        Ok(text) => text
            .trim()
            .parse::<u64>()
            .map(|n| n == 0)
            .map_err(|e| format!("{} had no valid process count: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::symlink_metadata(dir) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
                _ => Err(format!("{} could not be read: {e}", path.display())),
            }
        }
        Err(e) => Err(format!("{} could not be read: {e}", path.display())),
    }
}

fn clean(run_id: &str) -> String {
    run_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Polls `done` every 20 ms until it holds or `limit` passes; whether it held.
pub fn wait(limit: Duration, done: impl FnMut() -> bool) -> bool {
    wait_every(limit, Duration::from_millis(20), done)
}

/// Polls `done` every `step` until it holds or `limit` passes; whether it held.
fn wait_every(limit: Duration, step: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(step);
    }
}

fn read_number(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests;
