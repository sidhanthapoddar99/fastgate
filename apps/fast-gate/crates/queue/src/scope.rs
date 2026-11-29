//! Measuring a run: its command runs in a user systemd scope inside a slice of its own, so the
//! slice's cgroup counts the run's whole process tree, including any scope a project's own memory
//! guard makes in that slice. The slice outlives the command until it is stopped, so its peak and
//! CPU time are read whole after the command exits.

use crate::machine::{self, Usage};
use crate::model::RunId;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The variable that names the run's slice, for a project guard that can place its own scope in
/// a parent slice, such as Studio's `MEMORY_SCOPE_SLICE`.
pub const SLICE_ENV: &str = "FASTGATE_SLICE";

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

/// A run's slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    /// The unit name, such as `app-fastgate_19c8f0_3039_0_4d2_19c8f0a2b31.slice`.
    pub name: String,
    scope: String,
    dir: PathBuf,
}

impl Slice {
    /// A new slice for `run`, inside the slice this process runs in, so any limit a caller put
    /// on that slice binds the run too. Run IDs are unique only within one home, so the name also
    /// holds this process's ID and the time, and two homes' runs never share a slice. A `-` in a
    /// slice name nests it under another slice, so every character of the run ID other than a
    /// letter or a digit becomes `_`.
    pub fn for_run(run: &RunId) -> Self {
        let id: String = run
            .as_str()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let unit = format!(
            "{PREFIX}{id}_{:x}_{:x}",
            std::process::id(),
            crate::model::now_ms()
        );
        let own = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        let (name, rel) = place(own.trim(), &unit);
        Self {
            scope: format!("{}.scope", name.trim_end_matches(".slice")),
            dir: machine::cgroup_dir(&format!("{}/{rel}", manager_root())),
            name,
        }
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

    /// `argv` as a command that runs in a scope in this slice. Before the command starts, inside
    /// the scope, the file `ready` is created: `systemd-run` exits 1 when it cannot make a scope,
    /// as a failing command may, so only `ready` shows the command ran.
    pub fn wrap(&self, argv: &[OsString], ready: &Path) -> Command {
        let mut cmd = user_command("systemd-run");
        cmd.args(["--user", "--scope", "--quiet", "--collect"])
            .arg("--expand-environment=no")
            .arg(format!("--slice={}", self.name))
            .arg(format!("--unit={}", self.scope))
            .args(["--", "sh", "-c", ": > \"$0\" && exec \"$@\""])
            .arg(ready)
            .args(argv)
            .env(SLICE_ENV, &self.name);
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
        quiet(
            user_command("systemctl")
                .args(["--user", "set-property", "--runtime", &self.name])
                .arg(format!("CPUWeight={weight}")),
        )
    }

    /// Stops the slice, removes its cgroup, and drops the weight given to it. Read its usage first.
    pub fn stop(&self) {
        quiet(user_command("systemctl").args(["--user", "stop", &self.name]));
        quiet(user_command("systemctl").args(["--user", "revert", &self.name]));
        // systemd can leave the cgroup of a slice that went inactive before the stop. The kernel
        // removes only an empty cgroup with no children, so this takes nothing that still runs.
        let _ = std::fs::remove_dir(&self.dir);
    }
}

/// The cgroup of this user's systemd manager, under which every slice it makes lives.
fn manager_root() -> String {
    let uid = rustix::process::getuid().as_raw();
    format!("/user.slice/user-{uid}.slice/user@{uid}.service")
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
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(runtime_dir, PathBuf::from);
    runtime.join("systemd/private").exists() && on_path("systemd-run")
}

/// Runs `cmd` with its output dropped, and says whether it exited 0.
fn quiet(cmd: &mut Command) -> bool {
    cmd.stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// `program`, able to reach the user manager: it finds the manager through `XDG_RUNTIME_DIR`,
/// which a cleared environment lacks.
fn user_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    if std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        cmd.env("XDG_RUNTIME_DIR", runtime_dir());
    }
    cmd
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
    fn a_slice_name_never_nests() {
        let s = Slice::for_run(&RunId::new("19c8f0-3039-0.x").expect("id"));
        // Only the parent slice's name comes before the last `-`; the run's own part has none.
        let own = s.name.rsplit('-').next().expect("a name");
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
        let temp = tempfile::tempdir().expect("temp");
        let ready = temp.path().join("ready");
        assert!(slice.weigh(SUITE_WEIGHT), "systemd takes the weight");
        let status = slice
            .wrap(&argv, &ready)
            .status()
            .expect("systemd-run starts");
        assert!(status.success());
        assert!(ready.exists(), "the command ran in the scope");
        let dir = slice.dir();
        let used = usage(&dir).expect("the slice outlives the command");
        let weight = std::fs::read_to_string(dir.join("cpu.weight")).expect("cpu.weight");
        assert_eq!(weight.trim(), SUITE_WEIGHT.to_string());
        assert!(used.peak.expect("memory.peak") > 1 << 20, "{used:?}");
        slice.stop();
        assert!(usage(&dir).is_none(), "stopping removes the slice");
    }
}
