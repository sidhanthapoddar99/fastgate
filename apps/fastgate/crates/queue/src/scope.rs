//! A run's slice: its command runs in a user systemd scope inside a slice of its own, so the slice's
//! cgroup holds the run's whole process tree. The slice is the run: while it holds a process the
//! run's lease lives, a cancel ends what is in it, and its usage is the run's. It outlives the
//! command until it is stopped, so its CPU time is read whole after the command exits.

use crate::machine::{self, Usage};
use crate::model::RunId;
use fastgate_exec::process::scope::name as units;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// The CPU weight of an edit run's slice: systemd's default, so an edit run takes no CPU from work
/// outside fastgate, which keeps the same default.
pub const EDIT_WEIGHT: u32 = 100;

/// The CPU weight of a suite's slice: a tenth of an edit run's, so on a busy CPU the edit loop runs
/// first, and suites also yield to work outside fastgate.
pub const SUITE_WEIGHT: u32 = 10;

/// The CPU weight of a run of `class`.
pub fn weight(class: crate::model::Class) -> u32 {
    match class {
        crate::model::Class::Edit => EDIT_WEIGHT,
        crate::model::Class::Suite => SUITE_WEIGHT,
    }
}

/// The prefix used by leases from earlier fastgate versions.
const PREFIX: &str = "fastgate_";
/// Start monitoring a test's own descendants before the default global 60% threshold.
#[cfg(test)]
const OOMD_PRESSURE: &str = "40%";
mod client;
mod memory_high;
mod oom;
mod ownership;
pub(crate) use memory_high::MemoryHigh;
pub use oom::HeldUnit;
pub(crate) use oom::{CapBaseline, FailedScope, LauncherOom, SliceMemory};
#[cfg(test)]
pub(crate) use ownership::with_stalled_pin;
pub(crate) use ownership::{SliceOwnership, description};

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
        let own = machine::cgroup::own().ok();
        Self::for_run_at(run, own.as_deref())
    }

    pub(crate) fn for_run_at(run: &RunId, own: Option<&Path>) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let key = format!(
            "{run}/{}/{}/{n}",
            std::process::id(),
            crate::model::now_ms()
        );
        let unit = units::component('q', &key);
        let (name, rel) = run_placement(own, &unit);
        Self {
            scope: scope_unit(&name),
            dir: machine::cgroup_dir(&format!("{}/{rel}", manager_root())),
            name,
        }
    }

    pub(crate) fn validate(&self, run: &RunId) -> Result<(), String> {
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
    #[cfg(test)]
    pub fn command(&self, launcher: &[OsString], memory_max: Option<u64>) -> Command {
        self.command_with(launcher, memory_max, None, false)
    }

    pub(crate) fn command_owned(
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
                "OOMPolicy=kill",
            ]);
        if write_cap && fastgate_exec::process::scope::io_available() {
            cmd.args(["-p", "IOAccounting=yes"]);
        }
        if let Some(bytes) = memory_max {
            cmd.arg("-p").arg(format!("MemoryMax={bytes}"));
        }
        if let Some(description) = description {
            cmd.arg(format!("--description={description}"));
        }
        keep_runtime(&mut cmd);
        cmd.arg("--").args(launcher);
        cmd
    }

    /// The slice's cgroup folder.
    pub fn dir(&self) -> PathBuf {
        self.dir.clone()
    }

    #[cfg(test)]
    pub(crate) fn at_fixture_dir(mut self, dir: PathBuf) -> Self {
        self.dir = dir;
        self
    }

    /// Gives the slice a CPU weight before the run starts in it, for this boot only. The kernel
    /// shares a busy CPU between sibling cgroups by weight, so a lighter suite yields to an edit run
    /// beside it. Returns whether systemd took it.
    #[cfg(test)]
    fn weigh(&self, weight: u32) -> bool {
        quiet(
            user_command("systemctl")
                .args(["--user", "set-property", "--runtime", &self.name])
                .arg(format!("CPUWeight={weight}")),
        )
    }

    /// Enforce the hard cap and subscribe oomd as an independent pressure backstop.
    #[cfg(test)]
    fn cap(&self, bytes: u64) -> Result<(), String> {
        let dir = self.dir();
        let property = format!("MemoryMax={bytes}");
        let pressure = format!("ManagedOOMMemoryPressureLimit={OOMD_PRESSURE}");
        if !quiet(user_command("systemctl").args([
            "--user",
            "set-property",
            "--runtime",
            &self.name,
            &property,
            "MemoryHigh=infinity",
            "MemorySwapMax=0",
            "MemoryAccounting=yes",
            "TasksAccounting=yes",
            "ManagedOOMMemoryPressure=kill",
            &pressure,
        ])) {
            return Err(format!(
                "systemd did not configure the memory and oomd policy for {} at {bytes} bytes",
                self.name
            ));
        }
        verify_memory_cap(&dir, bytes)?;
        MemoryHigh::Unlimited.verify(&dir)
    }

    /// Verify the manager's policy once, with the launcher in the direct child scope.
    pub(crate) fn hold_launcher_units(
        &self,
        receipt: &SliceOwnership,
        memory_high: MemoryHigh,
        deadline: Instant,
        cancelled: impl Fn() -> Result<bool, String>,
    ) -> Result<Option<(SliceOwnership, [HeldUnit; 2])>, String> {
        let scope = self.dir.join(&self.scope);
        if machine::cgroup::own().map_err(|d| d.cause)? != scope {
            return Err(format!(
                "the launcher is not in its direct scope {}",
                scope.display()
            ));
        }
        memory_high.verify(&self.dir)?;
        let (owner, monitor) = self.bind_launcher_monitor(receipt)?;
        let slice = HeldUnit::from_slice(&self.dir, monitor);
        Ok(HeldUnit::hold_while(&scope, Some(deadline), cancelled)?
            .map(|scope| (owner, [slice, scope])))
    }

    /// Stops the slice, waiting for it, removes its cgroup, and drops the weight given to it. Read
    /// its usage first.
    #[cfg(test)]
    fn stop(&self) {
        quiet(user_command("systemctl").args(["--user", "stop", &self.name]));
        self.revert();
        // systemd can leave the cgroup of a slice that went inactive before the stop. The kernel
        // removes only an empty cgroup with no children, so this takes nothing that still runs.
        let _ = std::fs::remove_dir(&self.dir);
    }

    #[cfg(test)]
    fn revert(&self) {
        // Slice names are unique. Removing one unit's overrides needs no manager reload.
        quiet(user_command("systemctl").args(["--user", "--no-reload", "revert", &self.name]));
    }
}

/// Return the verified kernel hard bound. An inherited lease keeps its own pressure policy.
pub(crate) fn verify_memory_cap(dir: &Path, bytes: u64) -> Result<u64, String> {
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

fn read_memory_limit(dir: &Path, field: &str) -> Result<u64, String> {
    read_memory_field(dir, field)?
        .trim()
        .parse()
        .map_err(|_| format!("{} has no numeric limit", dir.join(field).display()))
}

fn read_memory_field(dir: &Path, field: &str) -> Result<String, String> {
    let path = dir.join(field);
    crate::bounded_io::text(&path).map_err(|e| format!("{} could not be read: {e}", path.display()))
}

fn missing(path: &Path) -> bool {
    crate::bounded_io::missing(path).unwrap_or(false)
}

/// The cgroup of this user's systemd manager, under which every slice it makes lives.
fn manager_root() -> String {
    let uid = rustix::process::getuid().as_raw();
    format!("/user.slice/user-{uid}.slice/user@{uid}.service")
}

fn run_placement(own: Option<&Path>, unit: &str) -> (String, String) {
    let rel = own
        .and_then(|path| path.strip_prefix(machine::CGROUP_ROOT).ok())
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

/// Whether this user has a systemd user manager that can make scopes: `systemd-run` is on the
/// path, and the manager's private socket exists.
pub fn available() -> bool {
    manager_dir().join("systemd/private").exists() && on_path("systemd-run")
}

/// As [`available`], or why the manager's socket could not be checked, for a reader that must
/// not take an unread answer for "no".
pub fn state() -> Result<bool, String> {
    let socket = manager_dir().join("systemd/private");
    let present = socket
        .try_exists()
        .map_err(|e| format!("{} could not be checked: {e}", socket.display()))?;
    Ok(present && on_path("systemd-run"))
}

#[cfg(test)]
fn quiet(cmd: &mut Command) -> bool {
    quiet_until(cmd, client::deadline())
}

#[cfg(test)]
fn quiet_until(cmd: &mut Command, deadline: Instant) -> bool {
    use fastgate_exec::client::{Capture, run_until};

    run_until(cmd, Capture::None, deadline).is_ok_and(|(status, _)| status.success())
}

/// `program`, able to reach the user manager. systemd's tools find the manager only through
/// `XDG_RUNTIME_DIR`, which a cleared environment lacks and a test points at a folder of its own.
fn user_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env("XDG_RUNTIME_DIR", manager_dir());
    cmd
}

/// Gives a scope's command the caller's own `XDG_RUNTIME_DIR`, where the queue lives, when
/// [`user_command`] replaced it for systemd.
fn keep_runtime(cmd: &mut Command) {
    if let Some(own) = std::env::var_os("XDG_RUNTIME_DIR")
        && Path::new(&own) != manager_dir()
    {
        let mut set = OsString::from("--setenv=XDG_RUNTIME_DIR=");
        set.push(own);
        cmd.arg(set);
    }
}

/// A native scope runs with this runtime path, including when the caller has none set.
pub fn payload_runtime() -> OsString {
    std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| manager_dir().into_os_string())
}

/// The runtime folder of this user's systemd manager: `XDG_RUNTIME_DIR` when the manager's socket
/// is there, and systemd's own place for this user otherwise.
pub fn manager_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        Some(dir) if dir.join("systemd/private").exists() => dir,
        _ => runtime_dir(),
    }
}

/// Where systemd keeps this user's runtime files when `XDG_RUNTIME_DIR` is unset.
pub(crate) fn runtime_dir() -> PathBuf {
    PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()))
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

/// The usage of the cgroup at `dir` now.
pub fn usage(dir: &Path) -> Option<Usage> {
    machine::usage(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use std::time::Instant;

    #[test]
    fn an_unresponsive_systemd_client_has_a_deadline() {
        let start = Instant::now();
        let mut client = Command::new("sleep");
        client.arg("3");
        assert!(!quiet_until(
            &mut client,
            std::time::Instant::now() + Duration::from_millis(15)
        ));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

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

    fn occupied_slice() -> (Slice, std::process::Child) {
        let slice = Slice::for_run(&RunId::generate());
        let mut child = slice
            .command(&["sleep".into(), "15".into()], None)
            .spawn()
            .expect("start an owned fixture scope");
        let dir = slice.dir();
        let start = Instant::now();
        while crate::store::populated(&dir) != Ok(true) {
            if child.try_wait().expect("fixture status").is_some()
                || start.elapsed() >= Duration::from_secs(5)
            {
                slice.stop();
                let _ = child.kill();
                let _ = child.wait();
                panic!("fixture never populated {}", dir.display());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        (slice, child)
    }

    #[test]
    fn the_slice_enforces_the_hard_cap_without_a_soft_throttle() {
        assert!(available(), "the test needs the user manager");
        let (slice, mut child) = occupied_slice();
        let cap = 64 << 20;
        let configured = slice.cap(cap);
        let dir = slice.dir();
        let max = read_memory_limit(&dir, "memory.max");
        let high = read_memory_field(&dir, "memory.high");
        let swap = read_memory_limit(&dir, "memory.swap.max");
        slice.stop();
        child.wait().expect("reap the fixture");

        configured.expect("systemd takes the memory limits");
        assert_eq!(max.expect("kernel hard cap"), cap);
        assert_eq!(high.expect("memory.high").trim(), "max");
        assert_eq!(swap.expect("kernel swap cap"), 0);
    }

    #[test]
    fn oomd_monitors_the_owned_slice_at_the_configured_threshold() {
        assert!(available(), "the test needs the user manager");
        let (slice, mut child) = occupied_slice();
        let configured = slice.cap(64 << 20);
        let group = read_memory_limit(&slice.dir().join(&slice.scope), "memory.oom.group");
        let output = user_command("systemctl")
            .args([
                "--user",
                "show",
                "-p",
                "ManagedOOMMemoryPressure",
                "-p",
                "ManagedOOMMemoryPressureLimit",
                &slice.name,
            ])
            .output();
        slice.stop();
        child.wait().expect("reap the fixture");
        configured.expect("the pressure policy was installed");
        assert_eq!(group.expect("kernel's launcher group"), 1);
        let output = output.expect("query the unit");
        assert!(output.status.success(), "{output:?}");
        let output = String::from_utf8(output.stdout).expect("properties");
        assert!(
            output
                .lines()
                .any(|line| line == "ManagedOOMMemoryPressure=kill"),
            "{output}"
        );
        let limit: u32 = output
            .lines()
            .find_map(|line| line.strip_prefix("ManagedOOMMemoryPressureLimit="))
            .expect("pressure limit")
            .parse()
            .expect("scaled limit");
        let scale = u64::from(u32::MAX);
        assert_eq!((u64::from(limit) * 10_000 + scale / 2) / scale, 4_000);
    }

    #[test]
    fn a_scoped_command_is_measured_in_its_slice() {
        // Every machine fastgate is built on has a user systemd; a test that could not run here
        // must not pass.
        assert!(available(), "no user systemd: the scope cannot be tested");
        let slice = Slice::for_run(&RunId::generate());
        let argv: Vec<OsString> = [
            "sh",
            "-c",
            "head -c 50000000 /dev/zero | tail -c 1 >/dev/null; sleep 0.3",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        assert!(slice.weigh(SUITE_WEIGHT), "systemd takes the weight");
        let limits = "d=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); \
                      cat $d/memory.swap.max $d/memory.max > \"$0\"";
        let temp = tempfile::tempdir().expect("temp");
        let file = temp.path().join("limits");
        let mut cmd = slice.command(
            &[
                OsString::from("sh"),
                "-c".into(),
                limits.into(),
                file.clone().into(),
            ],
            Some(64 << 20),
        );
        assert!(cmd.status().expect("systemd-run starts").success());
        // A run starts one scope; this second one in the same slice takes a name of its own.
        let mut second = slice.clone();
        second.scope = second.scope.replace(".scope", "_2.scope");
        let mut cmd = second.command(&argv, None);
        assert!(cmd.status().expect("systemd-run starts").success());
        let read = std::fs::read_to_string(&file).expect("the scope ran");
        let lines: Vec<&str> = read.lines().collect();
        assert_eq!(lines[0], "0", "swap is off in the run's scope");
        assert_eq!(
            lines[1],
            (64u64 << 20).to_string(),
            "the scope carries its limit"
        );
        let dir = slice.dir();
        let used = usage(&dir).expect("the slice outlives the command");
        let weight = std::fs::read_to_string(dir.join("cpu.weight")).expect("cpu.weight");
        assert_eq!(weight.trim(), SUITE_WEIGHT.to_string());
        assert!(used.peak.expect("memory.peak") > 1 << 20, "{used:?}");
        slice.stop();
        assert!(usage(&dir).is_none(), "stopping removes the slice");
    }
}
