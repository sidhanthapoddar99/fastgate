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

/// The root of the cgroup v2 tree.
const CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// The exit of a child that refused to start its work, because it could not see itself under its
/// slice with swap off.
pub const REFUSED_EXIT: i32 = 125;

/// What each child runs first, inside its new scope, before its own command: it reads its own
/// cgroup, requires it to lie under the target's slice and the run's slice to read swap off, and
/// only then leaves the marker and runs the command in its place. A cgroup or a limit it cannot
/// read refuses the start, so the work never runs outside the guard.
const CHECK: &str = r#"m=$1 root=$2 want=$3; shift 3
cg=$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)
case "$cg/" in
  "$want"/*) ;;
  *) echo "fast-gate: this child is in cgroup ${cg:-(unreadable)}, not under $want" >&2; exit 125 ;;
esac
limit=$(cat "$root${want%/*}/memory.swap.max" 2>/dev/null)
if [ "$limit" != 0 ]; then
  echo "fast-gate: the run's slice ${want%/*} reads memory.swap.max ${limit:-(unreadable)}, not 0" >&2
  exit 125
fi
: > "$m" || exit 125
"#;

/// Generates a command whose target assignments take effect only at the final exec.
/// Carrier variables are removed from the child's exported environment first.
fn check_script(names: &[&str]) -> Result<String, String> {
    let mut text = CHECK.to_owned();
    for i in 0..names.len() {
        text.push_str(&format!("export -n FASTGATE_GUARD_V_{i} || exit 125\n"));
    }
    for (i, name) in names.iter().enumerate() {
        let mut bytes = name.bytes();
        let valid = bytes
            .next()
            .is_some_and(|c| c == b'_' || c.is_ascii_alphabetic())
            && bytes.all(|c| c == b'_' || c.is_ascii_alphanumeric());
        if !valid {
            return Err(format!("the guard cannot export target variable `{name}`"));
        }
        text.push_str(&format!("{name}=${{FASTGATE_GUARD_V_{i}}} "));
    }
    text.push_str("exec \"$@\"");
    Ok(text)
}

/// The variables that carry `env`'s values through the guard's own programs to the command, under
/// names no program reads, in the order of `env`'s names in the prefix. The values never go on a
/// command line, because any user of the machine can read one.
pub fn guard_env(env: &[(String, String)]) -> Vec<(String, String)> {
    env.iter()
        .enumerate()
        .map(|(i, (_, v))| (format!("FASTGATE_GUARD_V_{i}"), v.clone()))
        .collect()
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
        let n = self.scopes.fetch_add(1, Ordering::Relaxed);
        let unit = self.name.trim_end_matches(".slice").replace('-', "_");
        let want = self.dir.strip_prefix(CGROUP_ROOT).map_or_else(
            |_| self.dir.to_string_lossy().into_owned(),
            |p| format!("/{}", p.to_string_lossy()),
        );
        Ok(vec![
            "systemd-run".into(),
            "--user".into(),
            "--scope".into(),
            "--quiet".into(),
            "--collect".into(),
            "--expand-environment=no".into(),
            format!("--unit={unit}_{n}"),
            format!("--slice={}", self.name),
            "--".into(),
            "bash".into(),
            "-c".into(),
            check_script(names)?,
            "fast-gate-guard".into(),
            marker.to_string_lossy().into_owned(),
            CGROUP_ROOT.into(),
            want,
        ])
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

fn stop(dir: &Path, name: &str) {
    let _ = kill_dir(dir);
    let _ = Command::new("systemctl")
        .args(["--user", "stop", name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Stops a run's slice from a signal handler that holds only its name and folder: kills it until
/// no process is left, then stops it. Whether the slice was seen to empty.
pub fn stop_named(name: &str, dir: &Path) -> Result<(), String> {
    let mut fault = None;
    let gone = wait(Duration::from_secs(5), || {
        let _ = kill_dir(dir);
        match emptied(dir) {
            Ok(gone) => gone,
            Err(why) => {
                fault.get_or_insert(why);
                false
            }
        }
    });
    stop(dir, name);
    if let Some(why) = fault {
        return Err(why);
    }
    if gone {
        Ok(())
    } else {
        Err(format!(
            "processes were still in {} after 5s of kills, or its count could not be read",
            dir.display()
        ))
    }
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
