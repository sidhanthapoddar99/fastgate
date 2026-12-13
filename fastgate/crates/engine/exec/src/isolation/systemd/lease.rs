//! A lease's slice: its command runs in a user systemd scope inside a slice of its own, so the
//! slice's cgroup holds the run's whole process tree. The slice is the run: while it holds a process
//! the run's lease lives, a cancel ends what is in it, and its usage is the run's. It outlives the
//! command until it is stopped, so its CPU time is read whole after the command exits.

use super::cgroup;
use super::cgroup::manager::{self, keep_runtime, user_command};
use super::scope::name as units;
use super::scope_kills;
use fastgate_base::RunId;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

pub use crate::isolation::types::{EDIT_WEIGHT, SUITE_WEIGHT, weight};

/// The prefix used by leases from earlier fastgate versions.
const PREFIX: &str = "fastgate_";
mod client;
mod memory_high;
mod oom;
mod ownership;
pub mod presence;
mod read_back;
pub use memory_high::MemoryHigh;
pub use oom::{CapBaseline, FailedScope, HeldUnit, LauncherOom, SliceMemory, slice_cap_hits};
pub use read_back::{Asked, applied, read_back};
#[cfg(any(test, feature = "test-lease"))]
pub mod testing;
pub use ownership::{SliceOwnership, description};

/// A run's slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    /// The unit name, including the parent slice’s stem.
    pub name: String,
    /// The scope the command runs in.
    pub scope: String,
    dir: PathBuf,
}

impl Slice {
    /// A new slice for `run`, under the caller's slice so its limits bind the new run.
    /// A run ID is unique only within one queue. Include the registering process, time
    /// and sequence in the name's fixed-width component.
    pub fn for_run(run: &RunId) -> Self {
        let own = cgroup::own().ok();
        Self::for_run_at(run, own.as_deref())
    }

    pub fn for_run_at(run: &RunId, own: Option<&Path>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let key = format!(
            "{run}/{}/{}/{n}",
            std::process::id(),
            fastgate_base::time::now_ms()
        );
        let unit = units::component('q', &key);
        let (name, rel) = run_placement(own, &unit);
        Self {
            scope: scope_unit(&name),
            dir: cgroup::dir(&format!("{}/{rel}", manager::manager_cgroup_path())),
            name,
        }
    }

    pub fn validate(&self, run: &RunId) -> Result<(), String> {
        units::check(&self.name, run.as_str())?;
        units::check(&self.scope, run.as_str())
    }

    /// The slice whose cgroup folder is `dir`, when it is one fastgate made.
    pub fn from_dir(dir: &Path) -> Option<Self> {
        let name = dir.file_name()?.to_str()?;
        let unit = name.strip_suffix(".slice")?;
        let own = unit.rsplit('-').next()?;
        (own.starts_with(PREFIX) || units::is_component(own, 'q')).then(|| Self {
            name: name.to_owned(),
            scope: scope_unit(name),
            dir: dir.to_path_buf(),
        })
    }

    /// `launcher` as a command that runs in a scope in this slice, with swap off, so a run that
    /// outgrows its memory is stopped rather than slowing the whole machine, and a stop that gives
    /// up on a process that ignores SIGTERM after ten seconds. `memory_max`, when given, is the
    /// scope's memory limit.
    #[cfg(any(test, feature = "test-lease"))]
    pub fn command(&self, launcher: &[OsString], memory_max: Option<u64>) -> Command {
        self.command_with(launcher, memory_max, None, false)
    }

    pub fn command_owned(
        &self,
        launcher: &[OsString],
        memory_max: Option<u64>,
        ack: &str,
        write_cap: bool,
    ) -> Command {
        self.command_with(launcher, memory_max, Some(description(ack)), write_cap)
    }

    fn command_with(
        &self,
        launcher: &[OsString],
        memory_max: Option<u64>,
        description: Option<String>,
        write_cap: bool,
    ) -> Command {
        let mut cmd = user_command("systemd-run");
        cmd.args(["--user", "--scope", "--quiet"])
            .arg("--expand-environment=no")
            .arg(format!("--slice={}", self.name))
            .arg(format!("--unit={}", self.scope))
            .args([
                "-p",
                "MemorySwapMax=0",
                "-p",
                "TimeoutStopSec=10s",
                "-p",
                "OOMPolicy=continue",
            ]);
        if write_cap && super::scope::io_available() {
            cmd.args(["-p", "IOAccounting=yes"]);
        }
        if let Some(bytes) = memory_max {
            cmd.arg("-p").arg(format!("MemoryMax={bytes}"));
        }
        if let Some(description) = description {
            cmd.arg(format!("--description={description}"));
        }
        keep_runtime(&mut cmd);
        // `systemd-run --scope` injects a fresh `INVOCATION_ID` after fastgate cleaned its
        // environment. Remove it through bash (`exec -- "$@"`) before the launcher starts so
        // binary paths containing `=` or spaces never get parsed as assignments and bash does not
        // re-export `SHLVL`.
        cmd.arg("--")
            .args([
                "/bin/bash",
                "-p",
                "-c",
                "unset -v INVOCATION_ID PWD OLDPWD && unset -v SHLVL && declare -a SHLVL && exec -- \"$@\"",
                "fastgate-launch",
            ])
            .args(launcher);
        cmd
    }

    /// The slice's cgroup folder.
    pub fn dir(&self) -> PathBuf {
        self.dir.clone()
    }

    #[cfg(any(test, feature = "test-lease"))]
    pub fn at_fixture_dir(mut self, dir: PathBuf) -> Self {
        self.dir = dir;
        self
    }

    /// Verify the manager's policy once, with the launcher in the direct child scope.
    pub fn hold_launcher_units(
        &self,
        receipt: &SliceOwnership,
        memory_high: MemoryHigh,
        deadline: Instant,
        cancelled: impl Fn() -> Result<bool, String>,
    ) -> Result<Option<(SliceOwnership, [HeldUnit; 2])>, String> {
        let scope = self.dir.join(&self.scope);
        if cgroup::own()? != scope {
            return Err(format!(
                "the launcher is not in its direct scope {}",
                scope.display()
            ));
        }
        memory_high.verify(&self.dir)?;
        // The payload has not started, so no process of the scope can be killed alone.
        scope_kills::end_whole(&scope, deadline)?;
        let (owner, monitor) = self.bind_launcher_monitor(receipt)?;
        let slice = HeldUnit::from_slice(&self.dir, monitor);
        Ok(HeldUnit::hold_while(&scope, Some(deadline), cancelled)?
            .map(|scope| (owner, [slice, scope])))
    }
}

/// Return the verified kernel hard bound. An inherited lease keeps its own pressure policy.
pub fn verify_memory_cap(dir: &Path, bytes: u64) -> Result<u64, String> {
    let max = read_memory_limit(dir, "memory.max")?;
    let swap = read_memory_limit(dir, "memory.swap.max")?;
    if 0 < max && max <= bytes && swap == 0 {
        return Ok(max);
    }
    Err(format!(
        "{} does not enforce MemoryMax={bytes} and MemorySwapMax=0 (max {max}, swap {swap})",
        dir.display(),
    ))
}

pub(super) fn read_memory_limit(dir: &Path, field: &str) -> Result<u64, String> {
    read_memory_field(dir, field)?
        .trim()
        .parse()
        .map_err(|_| format!("{} has no numeric limit", dir.join(field).display()))
}

fn read_memory_field(dir: &Path, field: &str) -> Result<String, String> {
    let path = dir.join(field);
    fastgate_base::bounded_io::text(&path)
        .map_err(|e| format!("{} could not be read: {e}", path.display()))
}

fn missing(path: &Path) -> bool {
    fastgate_base::bounded_io::missing(path).unwrap_or(false)
}

fn run_placement(own: Option<&Path>, unit: &str) -> (String, String) {
    let rel = own
        .and_then(|path| path.strip_prefix(cgroup::ROOT).ok())
        .and_then(Path::to_str)
        .unwrap_or_default();
    place(rel, unit)
}

/// The name of the slice `unit` makes inside the deepest slice of the user manager on the cgroup
/// line `own` (`0::<path>`), and its folder below the manager's cgroup. Outside the user manager,
/// or in no slice of it, the slice goes at the manager's top.
fn place(own: &str, unit: &str) -> (String, String) {
    let path = own.rsplit_once("::").map_or(own, |(_, p)| p);
    let below = path
        .split_once(".service/")
        .filter(|(head, _)| {
            head.rsplit('/')
                .next()
                .is_some_and(|s| s.starts_with("user@"))
        })
        .map_or("", |(_, rest)| rest);
    let parts: Vec<&str> = below.split('/').collect();
    let deepest = parts.iter().rposition(|p| p.ends_with(".slice"));
    match deepest {
        Some(i) => {
            let stem = parts[i].trim_end_matches(".slice");
            let name = units::slice_unit(Some(stem), unit);
            (name.clone(), format!("{}/{name}", parts[..=i].join("/")))
        }
        None => {
            let name = units::slice_unit(None, unit);
            (name.clone(), name)
        }
    }
}

fn scope_unit(slice: &str) -> String {
    let stem = slice.trim_end_matches(".slice");
    let leaf = stem.rsplit('-').next().expect("a slice component");
    if units::is_component(leaf, 'q') {
        format!("{}.scope", units::component('l', slice))
    } else {
        format!("{stem}.scope")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use std::time::Instant;

    #[test]
    fn a_slice_name_never_nests() {
        let s = Slice::for_run(&RunId::new("19c8f0-3039-0.x").expect("id"));
        // Only the parent slice's name comes before the last `-`; the run's own part has none.
        let own = s.name.rsplit('-').next().expect("a name");
        assert!(
            units::is_component(own.trim_end_matches(".slice"), 'q'),
            "{}",
            s.name
        );
        assert_eq!(Slice::from_dir(&s.dir()), Some(s.clone()));
        assert_eq!(s.scope.len(), 18);
        assert_eq!(
            Slice::from_dir(Path::new("/sys/fs/cgroup/user.slice")),
            None
        );
    }

    #[test]
    fn two_runs_whose_ids_map_to_one_name_get_two_slices() {
        let a = Slice::for_run(&RunId::new("a-b").expect("id"));
        let b = Slice::for_run(&RunId::new("a_b").expect("id"));
        let c = Slice::for_run(&RunId::new("a-b").expect("id"));
        assert_ne!(a.name, b.name);
        assert_ne!(a.name, c.name, "the same ID registered again");
    }

    #[test]
    fn a_run_slice_nests_in_the_callers_slice() {
        let svc = "0::/user.slice/user-1000.slice/user@1000.service";
        let (name, rel) = place(&format!("{svc}/app.slice/herdr.scope"), "fastgate_r");
        assert_eq!(
            (name.as_str(), rel.as_str()),
            ("app-fastgate_r.slice", "app.slice/app-fastgate_r.slice")
        );
        let (name, rel) = place(
            &format!("{svc}/cap.slice/cap-a.slice/x.scope"),
            "fastgate_r",
        );
        assert_eq!(name, "cap-a-fastgate_r.slice");
        assert_eq!(rel, "cap.slice/cap-a.slice/cap-a-fastgate_r.slice");
        let top = ("fastgate_r.slice".to_owned(), "fastgate_r.slice".to_owned());
        assert_eq!(place(&format!("{svc}/init.scope"), "fastgate_r"), top);
        assert_eq!(
            place(
                "0::/user.slice/user-1000.slice/session-2.scope",
                "fastgate_r"
            ),
            top
        );
        assert_eq!(place("0::/system.slice/foo.service", "fastgate_r"), top);
        let nested = Path::new("/sys/fs/cgroup/x/app.slice/app-fastgate_r_1_2.slice");
        assert!(Slice::from_dir(nested).is_some());
    }

    /// A gate's slice as its launcher makes it, with a command that waits for the test in its scope.
    #[test]
    fn a_live_slice_keeps_its_policy_its_scopes_limits_and_its_usage() {
        // Every machine fastgate is built on has a user systemd; a test that could not run here
        // must not pass.
        assert!(manager::available(), "the test needs the user manager");
        let slice = Slice::for_run(&RunId::generate());
        let created = slice
            .create_held(None, "live", 256 << 20, SUITE_WEIGHT, MemoryHigh::Gate)
            .expect("the lease's slice");
        let temp = tempfile::tempdir().expect("temp");
        let file = temp.path().join("limits");
        let script = "d=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); \
                      cat $d/memory.swap.max $d/memory.max > \"$0\"; \
                      head -c 50000000 /dev/zero | tail -c 1 >/dev/null; read -r _";
        let argv = ["sh".into(), "-c".into(), script.into(), file.clone().into()];
        let mut child = slice
            .command(&argv, Some(64 << 20))
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("systemd-run starts");
        let bound = testing::bind_live(&slice, &created);
        let policy = slice.bind_launcher_monitor(&created);
        let scope = slice.dir().join(&slice.scope);
        let end = Instant::now() + Duration::from_secs(5);
        while testing::populated(&scope) != Some(true) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        // systemd leaves the group kill to fastgate, which asks for it before the payload starts.
        let left = read_memory_limit(&scope, "memory.oom.group");
        let set = cgroup::kill_as_group(&scope, end);
        let group = read_memory_limit(&scope, "memory.oom.group");
        drop(child.stdin.take());
        let _ = child.wait().expect("reap the command");
        let used = cgroup::usage::read(&slice.dir());
        slice.stop_owned(&bound, false).expect("retire the slice");

        policy.expect("the manager holds the pressure policy");
        assert_eq!(left, Ok(0), "systemd's launcher group");
        set.expect("fastgate sets the launcher group");
        assert_eq!(group, Ok(1), "the kernel's launcher group");
        let limits = std::fs::read_to_string(&file).expect("the scope ran");
        assert_eq!(limits, format!("0\n{}\n", 64 << 20), "the scope's limits");
        let used = used.expect("the slice outlives the command");
        assert!(used.peak.expect("memory.peak") > 1 << 20, "{used:?}");
        assert!(cgroup::usage::read(&slice.dir()).is_none());
    }
}

#[cfg(test)]
mod applied_tests;
