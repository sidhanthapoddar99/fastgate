//! Measuring a run: its command runs in a user systemd scope inside a slice of its own, so the
//! slice's cgroup counts the run's whole process tree, including any scope a project's own memory
//! guard makes in that slice. The slice outlives the command until it is stopped, so its peak and
//! CPU time are read whole after the command exits.

use crate::machine::{self, Usage};
use crate::model::RunId;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The variable that names the run's slice, for a project guard that can place its own scope in
/// a parent slice, such as Studio's `MEMORY_SCOPE_SLICE`.
pub const SLICE_ENV: &str = "FASTGATE_SLICE";

/// A run's slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    /// The unit name, such as `fastgate_19c8f0_3039_0.slice`.
    pub name: String,
    scope: String,
}

impl Slice {
    /// The slice for `run`. A `-` in a slice name nests it under another slice, so every
    /// character other than a letter or a digit becomes `_`.
    pub fn for_run(run: &RunId) -> Self {
        let id: String = run
            .as_str()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        Self {
            name: format!("fastgate_{id}.slice"),
            scope: format!("fastgate_{id}.scope"),
        }
    }

    /// `argv` as a command that runs in a scope in this slice.
    pub fn wrap(&self, argv: &[OsString]) -> Command {
        let mut cmd = Command::new("systemd-run");
        cmd.args(["--user", "--scope", "--quiet", "--collect"])
            .arg("--expand-environment=no")
            .arg(format!("--slice={}", self.name))
            .arg(format!("--unit={}", self.scope))
            .arg("--")
            .args(argv)
            .env(SLICE_ENV, &self.name);
        cmd
    }

    /// The slice's cgroup folder, once process `pid` has moved into the scope: `None` when it does
    /// not within `wait`, such as when the command exits first.
    pub fn find(&self, pid: u32, wait: Duration) -> Option<PathBuf> {
        let end = Instant::now() + wait;
        let marker = format!("/{}/", self.name);
        loop {
            let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
            if let Some(rel) = text.lines().find_map(|l| l.strip_prefix("0::"))
                && let Some(at) = rel.find(&marker)
            {
                return Some(machine::cgroup_dir(&rel[..at + marker.len() - 1]));
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Stops the slice, which removes its cgroup. Read its usage first.
    pub fn stop(&self) {
        let _ = Command::new("systemctl")
            .args(["--user", "stop", &self.name])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Whether this user has a systemd user manager that can make scopes: `systemd-run` is on the
/// path, and the manager's private socket exists.
pub fn available() -> bool {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()))
        });
    runtime.join("systemd/private").exists() && on_path("systemd-run")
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
        assert_eq!(s.name, "fastgate_19c8f0_3039_0_x.slice");
        assert!(!s.name.trim_end_matches(".slice").contains('-'));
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
        let mut child = slice.wrap(&argv).spawn().expect("systemd-run starts");
        let dir = slice
            .find(child.id(), Duration::from_secs(5))
            .expect("the scope appears");
        assert!(child.wait().expect("waits").success());
        let used = usage(&dir).expect("the slice outlives the command");
        assert!(used.peak.expect("memory.peak") > 1 << 20, "{used:?}");
        slice.stop();
        assert!(usage(&dir).is_none(), "stopping removes the slice");
    }
}
