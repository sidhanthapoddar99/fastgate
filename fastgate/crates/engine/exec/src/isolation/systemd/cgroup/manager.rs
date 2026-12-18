//! The user's systemd manager, which owns every slice and scope of a run: where its cgroup and
//! its runtime folder lie, how a command reaches it, and whether it can be reached and delegates
//! what the slices need.
//!
//! Two callers find the runtime folder differently, and each keeps its own way: the runner slices
//! use the effective user's `/run/user/<euid>` and its bus, and the queue's slices use
//! `XDG_RUNTIME_DIR` when the manager's socket is there and the real user's `/run/user/<uid>`
//! otherwise. They agree unless the process runs with another effective user.

use crate::isolation::systemd::client::{self, properties, property};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// The cgroup folder of this user's systemd manager.
pub(crate) fn manager_dir() -> Result<PathBuf, String> {
    let own = std::fs::read_to_string("/proc/self/cgroup").ok();
    find_manager(Path::new(super::ROOT), own.as_deref(), uid())
}

/// The manager's folder under `root`. A process the manager started lies below it, so its own
/// cgroup path, from `own`, names it. A process in a login session, such as an SSH or a terminal
/// shell, lies in a sibling `session-<n>.scope`, so the folder is then found from the user's ID,
/// and must exist.
pub(crate) fn find_manager(
    root: &Path,
    own: Option<&str>,
    uid: Option<u32>,
) -> Result<PathBuf, String> {
    if let Some(path) = own.and_then(|t| t.lines().find_map(|l| l.strip_prefix("0::"))) {
        let mut base = root.to_path_buf();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            base.push(part);
            if part.starts_with("user@") && part.ends_with(".service") {
                return Ok(base);
            }
        }
    }
    let uid = uid.ok_or("this process's user ID could not be read from /proc/self/status")?;
    let dir = root.join(format!("user.slice/user-{uid}.slice/user@{uid}.service"));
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
pub(crate) fn uid() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("Uid:"))?;
    line.split_whitespace().next()?.parse().ok()
}

/// The stable runtime directory of this user on the host, for the effective user.
pub(crate) fn runtime_dir() -> PathBuf {
    Path::new("/run/user").join(rustix::process::geteuid().as_raw().to_string())
}

pub(crate) fn command(program: &str) -> Command {
    let mut cmd = Command::new(fastgate_base::executable::program(program));
    let runtime = runtime_dir();
    let bus = runtime.join("bus");
    if bus.exists() {
        // Recovery can run from a login with a different environment from the creator.
        cmd.env("XDG_RUNTIME_DIR", runtime).env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", bus.display()),
        );
    }
    cmd
}

/// A user manager that can supply the cgroup identity used to retire a runner slice.
pub(crate) struct GuardedManager {
    pub(crate) dir: PathBuf,
    pub(crate) deadline: Instant,
}

pub(crate) fn guarded() -> Result<GuardedManager, String> {
    guarded_until(client::default_deadline())
}

pub(crate) fn guarded_until(deadline: Instant) -> Result<GuardedManager, String> {
    let dir = manager_dir()?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    reachable(&dir, runtime.as_deref())?;
    // The existing root slice exposes the same property as the transient slices.
    // Query the running manager before any claim is recorded or any unit is submitted.
    let required = "the memory guard requires systemd 251 or newer with ControlGroupId";
    let reply = properties(
        &mut command("systemctl"),
        "-.slice",
        &["ControlGroupId"],
        deadline,
    )
    .map_err(|why| format!("{required}: {why}"))?;
    property(&reply, "ControlGroupId")
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| format!("{required}; the user manager did not supply the property"))?;
    Ok(GuardedManager { dir, deadline })
}

/// Whether the manager at `dir` can be reached through the bus in `runtime` and delegates the
/// controllers the slices need.
fn reachable(dir: &Path, runtime: Option<&Path>) -> Result<(), String> {
    let runtime =
        runtime.ok_or("XDG_RUNTIME_DIR is not set, so the user manager's bus cannot be found")?;
    let bus = runtime.join("bus");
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

/// The cgroup of this user's systemd manager, below the cgroup root, for the real user: under it
/// lives every slice the queue makes.
pub fn manager_cgroup_path() -> String {
    let uid = rustix::process::getuid().as_raw();
    format!("/user.slice/user-{uid}.slice/user@{uid}.service")
}

/// Whether this user has a systemd user manager that can make scopes: `systemd-run` is on the
/// path, and the manager's private socket exists.
pub fn available() -> bool {
    manager_runtime().join("systemd/private").exists() && on_path("systemd-run")
}

/// As [`available`], or why the manager's socket could not be checked, for a reader that must
/// not take an unread answer for "no".
pub fn state() -> Result<bool, String> {
    let socket = manager_runtime().join("systemd/private");
    let present = socket
        .try_exists()
        .map_err(|e| format!("{} could not be checked: {e}", socket.display()))?;
    Ok(present && on_path("systemd-run"))
}

/// `program`, able to reach the user manager. systemd's tools find the manager only through
/// `XDG_RUNTIME_DIR`, which a cleared environment lacks and a test points at a folder of its own.
pub fn user_command(program: &str) -> Command {
    let mut cmd = Command::new(fastgate_base::executable::program(program));
    cmd.env("XDG_RUNTIME_DIR", manager_runtime());
    cmd
}

/// Gives a scope's command the caller's own `XDG_RUNTIME_DIR` when [`user_command`] replaced it
/// for systemd.
pub fn keep_runtime(cmd: &mut Command) {
    if let Some(own) = std::env::var_os("XDG_RUNTIME_DIR")
        && Path::new(&own) != manager_runtime()
    {
        let mut set = OsString::from("--setenv=XDG_RUNTIME_DIR=");
        set.push(own);
        cmd.arg(set);
    }
}

/// The runtime folder of this user's systemd manager: `XDG_RUNTIME_DIR` when the manager's socket
/// is there, and systemd's own place for the real user otherwise.
pub fn manager_runtime() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from) {
        Some(dir) if dir.join("systemd/private").exists() => dir,
        _ => real_runtime_dir(),
    }
}

/// Where systemd keeps the real user's runtime files when `XDG_RUNTIME_DIR` is unset.
pub fn real_runtime_dir() -> PathBuf {
    PathBuf::from(format!("/run/user/{}", rustix::process::getuid().as_raw()))
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_manager_clients_use_the_resolved_program_and_keep_explicit_paths() {
        for name in ["systemctl", "busctl", "systemd-run", "/fixture/busctl"] {
            let expected = fastgate_base::executable::program(name);
            assert_eq!(command(name).get_program(), expected.as_os_str());
            assert_eq!(user_command(name).get_program(), expected.as_os_str());
        }
    }

    /// A cgroup tree with user 1000's manager delegating `controllers`.
    fn tree(controllers: &str) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().expect("temp");
        let manager = root
            .path()
            .join("user.slice/user-1000.slice/user@1000.service");
        std::fs::create_dir_all(&manager).expect("mkdir");
        std::fs::write(manager.join("cgroup.controllers"), controllers).expect("write");
        std::fs::create_dir_all(
            root.path()
                .join("user.slice/user-1000.slice/session-3.scope"),
        )
        .expect("mkdir");
        (root, manager)
    }

    #[test]
    fn a_login_session_finds_the_manager_beside_it_by_the_user_id() {
        let (root, manager) = tree("cpu memory pids");
        let session = "0::/user.slice/user-1000.slice/session-3.scope\n";
        assert_eq!(
            find_manager(root.path(), Some(session), Some(1000)),
            Ok(manager.clone())
        );
        let started = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope\n";
        assert_eq!(find_manager(root.path(), Some(started), None), Ok(manager));
        assert!(
            find_manager(root.path(), Some(session), None).is_err(),
            "no user ID"
        );
        assert!(
            find_manager(root.path(), Some(session), Some(1001)).is_err(),
            "another user's manager is not there"
        );
    }

    #[test]
    fn a_manager_is_reachable_only_through_its_bus_and_with_both_controllers() {
        let (_root, manager) = tree("cpu memory pids");
        let runtime = tempfile::tempdir().expect("temp");
        let no_bus = reachable(&manager, Some(runtime.path())).expect_err("no bus");
        assert!(no_bus.contains("cannot be reached"), "{no_bus}");
        assert!(reachable(&manager, None).is_err(), "no runtime folder");
        std::fs::write(runtime.path().join("bus"), "").expect("bus");
        assert_eq!(reachable(&manager, Some(runtime.path())), Ok(()));
        let (_r, partial) = tree("cpu memory");
        assert!(
            reachable(&partial, Some(runtime.path())).is_err(),
            "no pids controller"
        );
    }
}
