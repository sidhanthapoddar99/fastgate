//! The user's systemd manager, which owns every slice and scope of a run: where its cgroup lies,
//! and whether it can be reached and delegates what the slices need.

use std::path::PathBuf;

/// The cgroup folder of this user's systemd manager. A process the manager started lies below it,
/// so its own path names it. A process in a login session, such as an SSH or a terminal shell,
/// lies in a sibling `session-<n>.scope`, so the folder is found from the user's ID.
pub(super) fn manager_dir() -> Result<PathBuf, String> {
    let text = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    if let Some(path) = text.lines().find_map(|l| l.strip_prefix("0::")) {
        let mut base = String::from("/sys/fs/cgroup");
        for part in path.split('/').filter(|p| !p.is_empty()) {
            base.push('/');
            base.push_str(part);
            if part.starts_with("user@") && part.ends_with(".service") {
                return Ok(PathBuf::from(base));
            }
        }
    }
    let uid = uid().ok_or("this process's user ID could not be read from /proc/self/status")?;
    let dir = PathBuf::from(format!(
        "/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service"
    ));
    if dir.is_dir() {
        Ok(dir)
    } else {
        Err(format!(
            "no user systemd manager runs for user {uid}: {} does not exist",
            dir.display()
        ))
    }
}

/// The real user ID, from `/proc/self/status`.
fn uid() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
    line.split_whitespace().next()?.parse().ok()
}

/// Whether the user's systemd manager is reachable and delegates the memory and pids controllers,
/// which the slices need, or why not. Read from files, with no process started.
pub fn available() -> Result<(), String> {
    let dir = manager_dir()?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or("XDG_RUNTIME_DIR is not set, so the user manager's bus cannot be found")?;
    let bus = PathBuf::from(&runtime).join("bus");
    if !bus.exists() {
        return Err(format!(
            "{} does not exist, so the user manager cannot be reached",
            bus.display()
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
