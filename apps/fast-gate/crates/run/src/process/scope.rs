//! The run's cgroups: one transient systemd user slice for the whole run, with swap off, and inside
//! it one slice per target, each child of the target in a scope of its own. The run's slice makes
//! swap off hold for everything below it, because cgroup v2 applies an ancestor's `memory.swap.max`
//! to every descendant: a wrapper that starts its own scope in `FASTGATE_SLICE` is covered too. RAM
//! stays uncapped, so a tree that outgrows memory fails fast instead of pushing the machine into
//! swap.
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
const APPEAR: Duration = Duration::from_secs(2);

/// The run's own slice, the parent of every target's.
#[derive(Debug)]
pub struct RunSlice {
    pub name: String,
    pub dir: PathBuf,
}

impl RunSlice {
    /// Starts the run's slice with swap off and confirms the kernel holds that limit, or says why
    /// it could not. Systemd reads `-` in a slice name as nesting, so the name keeps only letters,
    /// digits and `_`.
    pub fn start(run_id: &str) -> Result<Self, String> {
        manager::available()?;
        let manager = manager::manager_dir()?;
        let name = format!("fastgate_{}.slice", clean(run_id));
        start_transient(&name)?;
        let slice = Self {
            dir: manager.join(&name),
            name,
        };
        if let Err(why) = slice.confirm() {
            slice.stop();
            return Err(why);
        }
        Ok(slice)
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
        let name = format!("{}-{index}.slice", self.name.trim_end_matches(".slice"));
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
    pub fn stop(&self) {
        stop(&self.dir, &self.name);
    }
}

/// Starts the transient slice `name` with swap off, in one D-Bus call, which leaves no drop-in
/// file behind and goes away when the slice stops.
fn start_transient(name: &str) -> Result<(), String> {
    let out = Command::new("busctl")
        .args([
            "--user",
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
        .output()
        .map_err(|e| format!("`busctl` could not be started: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "`busctl --user` could not start slice {name}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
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
    /// The prefix that starts a command in a new scope of this slice.
    pub fn prefix(&self) -> Vec<String> {
        let n = self.scopes.fetch_add(1, Ordering::Relaxed);
        let unit = self.name.trim_end_matches(".slice").replace('-', "_");
        vec![
            "systemd-run".into(),
            "--user".into(),
            "--scope".into(),
            "--quiet".into(),
            "--collect".into(),
            "--expand-environment=no".into(),
            format!("--unit={unit}_{n}"),
            format!("--slice={}", self.name),
            "--".into(),
        ]
    }

    /// The slice's cgroup folder, once a child has made it.
    pub fn locate(&self) -> Option<&Path> {
        self.dir.is_dir().then_some(self.dir.as_path())
    }

    /// The most memory the slice's processes held at once, in bytes.
    pub fn peak_bytes(&self) -> Option<u64> {
        read_number(&self.locate()?.join("memory.peak"))
    }

    /// Whether no process is left in the slice.
    pub fn retired(&self) -> bool {
        match self.locate() {
            Some(dir) => read_number(&dir.join("pids.current")) == Some(0),
            None => true,
        }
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

fn stop(dir: &Path, name: &str) {
    let _ = kill_dir(dir);
    let _ = Command::new("systemctl")
        .args(["--user", "stop", name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The name of a run's slice, for stopping it from a signal handler that holds only its name.
pub fn stop_named(name: &str, dir: &Path) {
    stop(dir, name);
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
mod tests {
    use super::*;

    fn run_slice(id: &str) -> RunSlice {
        let name = format!("fastgate_{}.slice", clean(id));
        RunSlice {
            dir: PathBuf::from("/sys/fs/cgroup/x").join(&name),
            name,
        }
    }

    #[test]
    fn a_target_slice_nests_in_the_runs_and_each_scope_has_its_own_unit() {
        let run = run_slice("20261129-0830-ab");
        assert_eq!(run.name, "fastgate_20261129_0830_ab.slice");
        let s = run.target(3);
        assert_eq!(s.name, "fastgate_20261129_0830_ab-3.slice");
        assert!(
            s.dir
                .ends_with("fastgate_20261129_0830_ab.slice/fastgate_20261129_0830_ab-3.slice")
        );
        let a = s.prefix();
        let b = s.prefix();
        assert_ne!(a, b, "two scopes never share a unit name");
        assert!(
            a.iter()
                .any(|x| x == "--unit=fastgate_20261129_0830_ab_3_0"),
            "{a:?}"
        );
        assert_eq!(a.last().map(String::as_str), Some("--"));
    }
}
