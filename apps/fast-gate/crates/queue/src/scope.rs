//! A run's slice: its command runs in a user systemd scope inside a slice of its own, so the slice's
//! cgroup holds the run's whole process tree. The slice is the run: while it holds a process the
//! run's lease lives, a cancel ends what is in it, and its usage is the run's. It outlives the
//! command until it is stopped, so its CPU time is read whole after the command exits.

use crate::machine::{self, Usage};
use crate::model::RunId;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The CPU weight of an edit run's slice: systemd's default, so an edit run takes no CPU from work
/// outside fast-gate, which keeps the same default.
pub const EDIT_WEIGHT: u32 = 100;

/// The CPU weight of a suite's slice: a tenth of an edit run's, so on a busy CPU the edit loop runs
/// first, and suites also yield to work outside fast-gate.
pub const SUITE_WEIGHT: u32 = 10;

/// The CPU weight of a run of `class`.
pub fn weight(class: crate::model::Class) -> u32 {
    match class {
        crate::model::Class::Edit => EDIT_WEIGHT,
        crate::model::Class::Suite => SUITE_WEIGHT,
    }
}

/// The start of every unit name fast-gate makes.
const PREFIX: &str = "fastgate_";
/// Start monitoring a test's own descendants before the default global 60% threshold.
const OOMD_PRESSURE: &str = "40%";
const WORKLOAD: &str = "-fastgate_work.slice";

/// A run's slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    /// The unit name, such as `app-fastgate_19c8f0_3039_19c8f0a2b31_0.slice`.
    pub name: String,
    /// The scope the command runs in.
    pub scope: String,
    dir: PathBuf,
}

impl Slice {
    /// A new slice for `run`, inside the slice this process runs in, so any limit a caller put
    /// on that slice binds the run too. Run IDs are unique only within one home, and two IDs can
    /// map to one name, so the name also holds this process's ID, the time and a count of the
    /// slices this process made, and no two registrations ever share a slice. A `-` in a
    /// slice name nests it under another slice, so every character of the run ID other than a
    /// letter or a digit becomes `_`.
    pub fn for_run(run: &RunId) -> Self {
        let own = machine::cgroup::own().ok();
        Self::for_run_at(run, own.as_deref())
    }

    pub(crate) fn for_run_at(run: &RunId, own: Option<&Path>) -> Self {
        let id: String = run
            .as_str()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let unit = format!(
            "{PREFIX}{id}_{:x}_{:x}_{n:x}",
            std::process::id(),
            crate::model::now_ms()
        );
        let (monitor, rel) = run_placement(own, &unit);
        let name = format!("{}{WORKLOAD}", monitor.trim_end_matches(".slice"));
        Self {
            scope: format!("{}.scope", name.trim_end_matches(".slice")),
            dir: machine::cgroup_dir(&format!("{}/{rel}/{name}", manager_root())),
            name,
        }
    }

    fn monitor(&self) -> Option<String> {
        let stem = self.name.strip_suffix(WORKLOAD)?;
        let name = format!("{stem}.slice");
        (stem.rsplit('-').next()?.starts_with(PREFIX)
            && self.dir.parent()?.file_name()? == name.as_str())
        .then_some(name)
    }

    /// The slice whose cgroup folder is `dir`, when it is one fast-gate made.
    pub fn from_dir(dir: &Path) -> Option<Self> {
        let name = dir.file_name()?.to_str()?;
        let unit = name.strip_suffix(".slice")?;
        let own = unit.rsplit('-').next()?;
        own.starts_with(PREFIX).then(|| Self {
            name: name.to_owned(),
            scope: format!("{unit}.scope"),
            dir: dir.to_path_buf(),
        })
    }

    /// `launcher` as a command that runs in a scope in this slice, with swap off, so a run that
    /// outgrows its memory is stopped rather than slowing the whole machine, and a stop that gives
    /// up on a process that ignores SIGTERM after ten seconds. `memory_max`, when given, is the
    /// scope's memory limit.
    pub fn command(&self, launcher: &[OsString], memory_max: Option<u64>) -> Command {
        let mut cmd = user_command("systemd-run");
        cmd.args(["--user", "--scope", "--quiet", "--collect"])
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
        if let Some(bytes) = memory_max {
            cmd.arg("-p").arg(format!("MemoryMax={bytes}"));
        }
        keep_runtime(&mut cmd);
        cmd.arg("--").args(launcher);
        cmd
    }

    /// The slice's cgroup folder.
    pub fn dir(&self) -> PathBuf {
        self.dir.clone()
    }

    /// Gives the slice a CPU weight before the run starts in it, for this boot only. The kernel
    /// shares a busy CPU between sibling cgroups by weight, so a lighter suite yields to an edit run
    /// beside it. Returns whether systemd took it.
    pub fn weigh(&self, weight: u32) -> bool {
        let set = |unit: &str| {
            quiet(
                user_command("systemctl")
                    .args(["--user", "set-property", "--runtime", unit])
                    .arg(format!("CPUWeight={weight}")),
            )
        };
        // The monitor competes with the other runs at their common sibling level.
        // The workload also keeps its weight for the slice's existing usage contract.
        set(&self.name) && self.monitor().is_none_or(|monitor| set(&monitor))
    }

    /// Enforce the grant and start reclaim a little below it, before any work starts.
    pub(crate) fn cap(&self, bytes: u64) -> Result<(), String> {
        let dir = self.dir();
        let property = format!("MemoryMax={bytes}");
        let high = format!("MemoryHigh={}", high_for(bytes));
        if !quiet(user_command("systemctl").args([
            "--user",
            "set-property",
            "--runtime",
            &self.name,
            &property,
            &high,
            "MemorySwapMax=0",
            "MemoryAccounting=yes",
            "TasksAccounting=yes",
        ])) {
            return Err(format!(
                "systemd did not configure the memory cap for {} at {bytes} bytes",
                self.name
            ));
        }
        verify_memory_cap(&dir, bytes)?;
        if let Some(monitor) = self.monitor() {
            let pressure = format!("ManagedOOMMemoryPressureLimit={OOMD_PRESSURE}");
            // In systemd 261 oomd treats memory.oom.group=1 as a single candidate and
            // does not look beneath it. Keep the runner, targets, and their own scopes
            // in that group. Oomd monitors the dedicated parent and kills its one child
            // recursively; a wrapper cannot outlive a killed sibling and return zero.
            set_oom_group(&dir)?;
            if !quiet(user_command("systemctl").args([
                "--user",
                "set-property",
                "--runtime",
                &monitor,
                "MemoryAccounting=yes",
                "ManagedOOMMemoryPressure=kill",
                &pressure,
            ])) {
                return Err(format!(
                    "systemd did not configure the oomd policy for {monitor}"
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn verify_oom_group(&self) -> Result<(), String> {
        if self.monitor().is_some() && read_memory_limit(&self.dir, "memory.oom.group")? != 1 {
            return Err(format!(
                "{} lost its whole-run oomd group",
                self.dir.display()
            ));
        }
        Ok(())
    }

    /// Stops the slice, waiting for it, removes its cgroup, and drops the weight given to it. Read
    /// its usage first.
    pub fn stop(&self) {
        quiet(user_command("systemctl").args(["--user", "stop", &self.name]));
        self.revert();
        self.stop_monitor(false);
        // systemd can leave the cgroup of a slice that went inactive before the stop. The kernel
        // removes only an empty cgroup with no children, so this takes nothing that still runs.
        let _ = std::fs::remove_dir(&self.dir);
    }

    /// Asks systemd to stop the slice and drop its weight, without waiting for its processes.
    /// Keep the cleanup record unless a subsequent lookup proves the slice's cgroup is gone.
    pub fn stop_now(&self) -> bool {
        match self.dir.symlink_metadata() {
            Ok(_) => {}
            Err(e) => return e.kind() == std::io::ErrorKind::NotFound && self.stop_monitor(true),
        }
        quiet(user_command("systemctl").args(["--user", "stop", "--no-block", &self.name]));
        self.revert();
        let _ = std::fs::remove_dir(&self.dir);
        missing(&self.dir) && self.stop_monitor(true)
    }

    fn stop_monitor(&self, now: bool) -> bool {
        let Some(name) = self.monitor() else {
            return true;
        };
        let dir = self.dir.parent().expect("monitor directory");
        let mut cmd = user_command("systemctl");
        cmd.arg("--user");
        if now {
            cmd.arg("--no-block");
        }
        quiet(cmd.args(["stop", &name]));
        revert(&name);
        let _ = std::fs::remove_dir(dir);
        missing(dir)
    }

    fn revert(&self) {
        revert(&self.name);
    }
}

fn revert(name: &str) {
    // Names are unique. Remove the unit's overrides without reloading other runs.
    quiet(user_command("systemctl").args(["--user", "--no-reload", "revert", name]));
}

pub(crate) fn set_oom_group(dir: &Path) -> Result<(), String> {
    let path = dir.join("memory.oom.group");
    std::fs::write(&path, "1").map_err(|e| format!("{} could not be set: {e}", path.display()))
}

/// Throttle after nine tenths of the grant. Round down without overflowing.
fn high_for(bytes: u64) -> u64 {
    bytes.saturating_sub(bytes.div_ceil(10))
}

/// Check the live kernel limits after the launcher is placed there.
pub(crate) fn verify_memory_cap(dir: &Path, bytes: u64) -> Result<(), String> {
    let max = read_memory_limit(dir, "memory.max")?;
    let high = read_memory_limit(dir, "memory.high")?;
    let swap = read_memory_limit(dir, "memory.swap.max")?;
    if 0 < high && high < max && high <= high_for(bytes) && max <= bytes && swap == 0 {
        return Ok(());
    }
    Err(format!(
        "{} does not enforce MemoryMax={bytes}, MemoryHigh={}, and MemorySwapMax=0 (max {max}, high {high}, swap {swap})",
        dir.display(),
        high_for(bytes)
    ))
}

/// The slice's recursive OOM kill count. A wrapper can catch a child's exit and return zero,
/// so its status alone cannot show that the whole run stayed inside its cap.
pub(crate) fn memory_kills(dir: &Path) -> Result<u64, String> {
    let file = dir.join("memory.events");
    let text = crate::bounded_io::text(&file)
        .map_err(|e| format!("{} could not be read: {e}", file.display()))?;
    crate::machine::parse::keyed(&text, "oom_kill")
        .ok_or_else(|| format!("{} has no oom_kill counter", file.display()))
}

fn read_memory_limit(dir: &Path, field: &str) -> Result<u64, String> {
    let path = dir.join(field);
    let text = crate::bounded_io::text(&path)
        .map_err(|e| format!("{} could not be read: {e}", path.display()))?;
    text.trim()
        .parse()
        .map_err(|_| format!("{} has no numeric limit", path.display()))
}

fn missing(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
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
            let name = format!("{stem}-{unit}.slice");
            (name.clone(), format!("{}/{name}", parts[..=i].join("/")))
        }
        None => {
            let name = format!("{unit}.slice");
            (name.clone(), name)
        }
    }
}

/// Whether this user has a systemd user manager that can make scopes: `systemd-run` is on the
/// path, and the manager's private socket exists.
pub fn available() -> bool {
    manager_dir().join("systemd/private").exists() && on_path("systemd-run")
}

/// Commands waiting for a systemd reply get a deadline even when the user manager stalls.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(15);

fn quiet(cmd: &mut Command) -> bool {
    quiet_until(cmd, CLIENT_TIMEOUT)
}

fn quiet_until(cmd: &mut Command, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    let mut command = std::mem::replace(cmd, Command::new("/bin/false"));
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let Ok(mut child) = crate::launch::spawn_bounded(command, timeout) else {
        return false;
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
            _ => break,
        }
    }
    let _ = child.kill();
    // SIGKILL does not wake an uninterruptible kernel wait. Reap off the callers' path.
    let _ = std::thread::Builder::new().spawn(move || child.wait());
    false
}

/// `program`, able to reach the user manager. systemd's tools find the manager only through
/// `XDG_RUNTIME_DIR`, which a cleared environment lacks and a test points at a folder of its own.
fn user_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env("XDG_RUNTIME_DIR", manager_dir())
        .env("SYSTEMD_BUS_TIMEOUT", "5s");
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

/// The runtime folder of this user's systemd manager: `XDG_RUNTIME_DIR` when the manager's socket
/// is there, and systemd's own place for this user otherwise.
fn manager_dir() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        Some(dir) if dir.join("systemd/private").exists() => dir,
        _ => runtime_dir(),
    }
}

/// Where systemd keeps this user's runtime files when `XDG_RUNTIME_DIR` is unset.
fn runtime_dir() -> PathBuf {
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

    #[test]
    fn an_unresponsive_systemd_client_has_a_deadline() {
        let start = Instant::now();
        let mut client = Command::new("sleep");
        client.arg("3");
        assert!(!quiet_until(&mut client, Duration::from_millis(15)));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_slice_name_never_nests() {
        let s = Slice::for_run(&RunId::new("19c8f0-3039-0.x").expect("id"));
        // Only the parent slice's name comes before the last `-`; the run's own part has none.
        let monitor = s.monitor().expect("owned monitor");
        let own = monitor.rsplit('-').next().expect("a name");
        assert!(own.starts_with("fastgate_19c8f0_3039_0_x_"), "{}", s.name);
        assert_eq!(Slice::from_dir(&s.dir()), Some(s.clone()));
        assert!(
            !Slice::for_run(&RunId::new("x").expect("id"))
                .name
                .ends_with("-fastgate_x.slice")
        );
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
    fn the_slice_throttles_below_its_hard_memory_cap() {
        assert!(
            available(),
            "a user manager is needed to inspect the live slice"
        );
        let (slice, mut child) = occupied_slice();
        let cap = 64 << 20;
        let configured = slice.cap(cap);
        let dir = slice.dir();
        let high = read_memory_limit(&dir, "memory.high");
        let max = read_memory_limit(&dir, "memory.max");
        let swap = read_memory_limit(&dir, "memory.swap.max");
        slice.stop();
        child.wait().expect("reap the fixture");
        configured.expect("systemd takes the memory limits");
        assert_eq!(max.expect("kernel hard cap"), cap);
        let high = high.expect("kernel throttle limit");
        assert!((cap * 89 / 100..cap).contains(&high), "{high}");
        assert_eq!(swap.expect("kernel swap cap"), 0);
    }

    #[test]
    fn oomd_monitors_the_owned_slice_at_the_configured_threshold() {
        assert!(available(), "the test needs the user manager");
        let (slice, mut child) = occupied_slice();
        let configured = slice.cap(64 << 20);
        let group = slice.verify_oom_group();
        let output = user_command("systemctl")
            .args([
                "--user",
                "show",
                "-p",
                "ManagedOOMMemoryPressure",
                "-p",
                "ManagedOOMMemoryPressureLimit",
                &slice.monitor().expect("owned monitor"),
            ])
            .output();
        slice.stop();
        child.wait().expect("reap the fixture");
        configured.expect("the pressure policy was installed");
        group.expect("its single workload child is the whole-run candidate");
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
        // Every machine fast-gate is built on has a user systemd; a test that could not run here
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
        for weighted in [&dir, dir.parent().expect("monitor folder")] {
            let weight = std::fs::read_to_string(weighted.join("cpu.weight")).expect("cpu.weight");
            assert_eq!(
                weight.trim(),
                SUITE_WEIGHT.to_string(),
                "{}",
                weighted.display()
            );
        }
        assert!(used.peak.expect("memory.peak") > 1 << 20, "{used:?}");
        slice.stop();
        assert!(usage(&dir).is_none(), "stopping removes the slice");
    }
}
