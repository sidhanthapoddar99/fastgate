//! A target's cgroup: a transient systemd user slice that every child of the target runs in, each
//! child in its own scope inside it. The slice gives the peak memory of the whole process tree,
//! tells when the tree has retired, and kills it at its time cap.
//!
//! Each scope turns swap off and leaves RAM uncapped. A wrapper that starts its own scope can join
//! the slice through `FASTGATE_SLICE`. With the guard off, children run in fast-gate's own process
//! group, and the peak is reported as unmeasured.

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
            // Swap off, RAM uncapped: a tree that outgrows memory fails fast instead of pushing
            // the machine into swap.
            "--property=MemorySwapMax=0".into(),
            "--".into(),
        ]
    }

    /// Finds the slice's cgroup folder. It exists from the first child's start until the slice
    /// is stopped.
    pub fn locate(&mut self) -> Option<&PathBuf> {
        if self.cgroup.is_none() {
            // A slice with no dash in its name sits right under the user manager's folder, so
            // the folder is known without asking systemd; `systemctl show` is the fallback.
            if let Some(dir) = manager_dir().map(|m| m.join(&self.name))
                && dir.is_dir()
            {
                self.cgroup = Some(dir);
                return self.cgroup.as_ref();
            }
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
}

/// Stops these slices in one call, so systemd removes their cgroups.
pub fn stop_all(names: &[String]) {
    if names.is_empty() {
        return;
    }
    let _ = Command::new("systemctl")
        .args(["--user", "stop"])
        .args(names)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The cgroup folder of this user's systemd manager: this process's own cgroup path up to its
/// `user@<uid>.service` part. `None` outside a user manager.
fn manager_dir() -> Option<PathBuf> {
    let text = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = text.lines().find_map(|l| l.strip_prefix("0::"))?;
    let mut base = String::from("/sys/fs/cgroup");
    for part in path.split('/').filter(|p| !p.is_empty()) {
        base.push('/');
        base.push_str(part);
        if part.starts_with("user@") && part.ends_with(".service") {
            return Some(PathBuf::from(base));
        }
    }
    None
}

/// Whether this process runs under a user systemd manager that delegates the memory and pids
/// controllers, which the slice needs, or why not. Read from the cgroup files, with no process
/// started; a scope that still fails to start is caught after its child ends, by its missing slice.
pub fn available() -> Result<(), String> {
    let dir = manager_dir().ok_or("this process is not under a user systemd manager")?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or("XDG_RUNTIME_DIR is not set, so `systemd-run --user` cannot reach the manager")?;
    let sockets = ["systemd/private", "bus"].map(|s| PathBuf::from(&runtime).join(s));
    if !sockets.iter().any(|s| s.exists()) {
        return Err(format!(
            "neither {} nor {} exists, so `systemd-run --user` cannot reach the manager",
            sockets[0].display(),
            sockets[1].display()
        ));
    }
    let controllers = std::fs::read_to_string(dir.join("cgroup.controllers"))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let has: Vec<&str> = controllers.split_whitespace().collect();
    for need in ["memory", "pids"] {
        if !has.contains(&need) {
            return Err(format!(
                "the user manager does not delegate the `{need}` controller"
            ));
        }
    }
    Ok(())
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
