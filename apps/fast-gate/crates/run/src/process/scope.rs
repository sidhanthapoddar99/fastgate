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
exec "$@""#;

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
    /// leaves `marker` only once the scope is seen under this slice with swap off.
    pub fn prefix(&self, marker: &Path) -> Vec<String> {
        let n = self.scopes.fetch_add(1, Ordering::Relaxed);
        let unit = self.name.trim_end_matches(".slice").replace('-', "_");
        let want = self.dir.strip_prefix(CGROUP_ROOT).map_or_else(
            |_| self.dir.to_string_lossy().into_owned(),
            |p| format!("/{}", p.to_string_lossy()),
        );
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
            "sh".into(),
            "-c".into(),
            CHECK.into(),
            "fast-gate-guard".into(),
            marker.to_string_lossy().into_owned(),
            CGROUP_ROOT.into(),
            want,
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

    /// Whether no process is left in the slice: its count reads 0, or its folder is known not to
    /// exist. A folder that cannot be looked at, or a count that cannot be read, is not retired.
    pub fn retired(&self) -> bool {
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
    let emptied = wait(Duration::from_secs(5), || {
        let _ = kill_dir(dir);
        emptied(dir)
    });
    stop(dir, name);
    if emptied {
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
fn emptied(dir: &Path) -> bool {
    match read_number(&dir.join("pids.current")) {
        Some(n) => n == 0,
        None => absent(dir),
    }
}

/// Whether `dir` is known not to exist, as opposed to failing to be looked at.
fn absent(dir: &Path) -> bool {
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
        let a = s.prefix(Path::new("/m"));
        let b = s.prefix(Path::new("/m"));
        assert_ne!(a, b, "two scopes never share a unit name");
        assert!(
            a.iter()
                .any(|x| x == "--unit=fastgate_20261129_0830_ab_3_0"),
            "{a:?}"
        );
        assert_eq!(
            a.last().map(String::as_str),
            Some("/x/fastgate_20261129_0830_ab.slice/fastgate_20261129_0830_ab-3.slice")
        );
    }

    /// Runs the check as a child's scope does, with `root` for the cgroup root and `want` for the
    /// target's slice, then `echo ran`.
    fn check(root: &Path, want: &str, marker: &Path) -> std::process::Output {
        Command::new("sh")
            .args(["-c", CHECK, "fast-gate-guard"])
            .arg(marker)
            .arg(root)
            .args([want, "echo", "ran"])
            .output()
            .expect("sh runs")
    }

    fn own_cgroup() -> String {
        std::fs::read_to_string("/proc/self/cgroup")
            .expect("cgroup")
            .lines()
            .find_map(|l| l.strip_prefix("0::"))
            .expect("a v2 line")
            .to_owned()
    }

    #[test]
    fn a_child_starts_its_command_only_under_its_slice_with_swap_off() {
        let dir = tempfile::tempdir().expect("temp");
        let want = own_cgroup();
        let parent = Path::new(&want).parent().expect("a parent").to_owned();
        let limit = dir
            .path()
            .join(parent.strip_prefix("/").expect("absolute"))
            .join("memory.swap.max");
        std::fs::create_dir_all(limit.parent().expect("folder")).expect("mkdir");
        let marker = dir.path().join("m");
        for (value, starts) in [(Some("0\n"), true), (Some("max\n"), false), (None, false)] {
            let _ = std::fs::remove_file(&limit);
            if let Some(v) = value {
                std::fs::write(&limit, v).expect("write");
            }
            let _ = std::fs::remove_file(&marker);
            let out = check(dir.path(), &want, &marker);
            let ran = String::from_utf8_lossy(&out.stdout).contains("ran");
            assert_eq!(ran, starts, "{value:?}: {out:?}");
            assert_eq!(marker.exists(), starts, "{value:?}");
            if !starts {
                assert_eq!(out.status.code(), Some(REFUSED_EXIT), "{value:?}");
            }
        }
        std::fs::write(&limit, "0\n").expect("write");
        let _ = std::fs::remove_file(&marker);
        let elsewhere = check(dir.path(), "/not/this/one", &marker);
        assert_eq!(elsewhere.status.code(), Some(REFUSED_EXIT), "{elsewhere:?}");
        assert!(
            !marker.exists(),
            "a child outside its slice never starts its command"
        );
    }
}
