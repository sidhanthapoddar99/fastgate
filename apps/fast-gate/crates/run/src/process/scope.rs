//! A target's cgroup: a transient systemd user slice that every child of the target runs in, each
//! child in its own scope inside it. The slice gives the peak memory of the whole process tree,
//! tells when the tree has retired, and kills it at its time cap.
//!
//! A wrapper that starts its own scope can join the slice through `FASTGATE_SLICE`, such as
//! Studio's `memory-scope.sh` through its `MEMORY_SCOPE_SLICE`. Without user systemd, as in most
//! CI, children run in fast-gate's own process group, and the peak is reported as unmeasured.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// The variable that names the slice to every child, so a wrapper can put its own scope in it.
pub const SLICE_ENV: &str = "FASTGATE_SLICE";

/// A target's slice.
#[derive(Debug)]
pub struct Slice {
    pub name: String,
    /// The slice's cgroup folder, once a child has made it.
    cgroup: Option<PathBuf>,
    scopes: AtomicU32,
}

impl Slice {
    /// A slice for one target of one run. Systemd reads `-` in a slice name as nesting, so the
    /// name keeps only letters, digits and `_`.
    pub fn new(run_id: &str, index: usize) -> Self {
        let clean: String = run_id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        Self {
            name: format!("fastgate_{clean}_{index}.slice"),
            cgroup: None,
            scopes: AtomicU32::new(0),
        }
    }

    /// A handle on a slice that already exists, such as from a watchdog thread.
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            cgroup: None,
            scopes: AtomicU32::new(0),
        }
    }

    /// The prefix that starts a command in a new scope of this slice.
    pub fn prefix(&self) -> Vec<String> {
        let n = self.scopes.fetch_add(1, Ordering::Relaxed);
        let unit = self.name.trim_end_matches(".slice").to_owned();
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

    /// Finds the slice's cgroup folder. It exists from the first child's start until the slice
    /// is stopped.
    pub fn locate(&mut self) -> Option<&PathBuf> {
        if self.cgroup.is_none() {
            let out = Command::new("systemctl")
                .args([
                    "--user",
                    "show",
                    &self.name,
                    "-p",
                    "ControlGroup",
                    "--value",
                ])
                .stderr(Stdio::null())
                .output()
                .ok()?;
            let rel = String::from_utf8(out.stdout).ok()?.trim().to_owned();
            let dir = PathBuf::from(format!("/sys/fs/cgroup{rel}"));
            self.cgroup = (!rel.is_empty() && dir.is_dir()).then_some(dir);
        }
        self.cgroup.as_ref()
    }

    /// The most memory the slice's processes held at once, in bytes.
    pub fn peak_bytes(&mut self) -> Option<u64> {
        let dir = self.locate()?;
        read_number(&dir.join("memory.peak"))
    }

    /// Whether no process is left in the slice.
    pub fn retired(&mut self) -> bool {
        match self.locate() {
            Some(dir) => read_number(&dir.join("pids.current")) == Some(0),
            None => true,
        }
    }

    /// Kills every process in the slice.
    pub fn kill(&mut self) -> bool {
        match self.locate() {
            Some(dir) => std::fs::write(dir.join("cgroup.kill"), "1").is_ok(),
            None => false,
        }
    }

    /// Waits up to `grace` for the tree to retire, kills what is left, and waits again. Whether
    /// the tree retired.
    pub fn wait_retired(&mut self, grace: Duration) -> bool {
        if wait(grace, || self.retired()) {
            return true;
        }
        self.kill();
        wait(Duration::from_secs(5), || self.retired())
    }

    /// Stops the slice, so systemd removes its cgroup.
    pub fn stop(&mut self) {
        let _ = Command::new("systemctl")
            .args(["--user", "stop", &self.name])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Whether a transient user scope can be started here: user systemd answers and the cgroup
/// controllers fast-gate reads are delegated.
pub fn available() -> bool {
    Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--collect", "--", "true"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn wait(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn read_number(path: &std::path::Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slice_name_has_no_dash_and_each_scope_its_own_unit() {
        let s = Slice::new("20261129-0830-ab", 3);
        assert_eq!(s.name, "fastgate_20261129_0830_ab_3.slice");
        let a = s.prefix();
        let b = s.prefix();
        assert_ne!(a, b, "two scopes never share a unit name");
        assert_eq!(a.last().map(String::as_str), Some("--"));
    }
}
