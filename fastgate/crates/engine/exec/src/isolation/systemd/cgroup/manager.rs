//! The user's systemd manager, which owns every slice and scope of a run: where its cgroup and
//! its runtime folder lie, how a command reaches it, and whether it can be reached and delegates
//! what the slices need.
//!
//! Every client reaches the account's own manager, in `/run/user/<uid>` of the effective user, and
//! never the one the caller's `XDG_RUNTIME_DIR` names. A unit that one login started is then looked
//! up and stopped through the same manager from every other login. Another manager would truthfully
//! say that it holds no such unit, and a live unit would count as gone.

use crate::isolation::systemd::client::{self, properties, property};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// The cgroup folder of this user's systemd manager.
pub(crate) fn manager_dir() -> Result<PathBuf, String> {
    let own = std::fs::read_to_string("/proc/self/cgroup").ok();
    find_manager(Path::new(super::ROOT), own.as_deref(), account()?)
}

/// The folder of user `uid`'s manager under `root`. A process the manager started lies below it, so
/// its own cgroup path, from `own`, names it. A process in a login session, such as an SSH or a
/// terminal shell, lies in a sibling `session-<n>.scope`, and one that `sudo` started lies under
/// the manager of the user who called it. The folder is then found from the user's ID, and must
/// exist.
pub(crate) fn find_manager(root: &Path, own: Option<&str>, uid: u32) -> Result<PathBuf, String> {
    let unit = format!("user@{uid}.service");
    if let Some(path) = own.and_then(fastgate_base::kernel_files::cgroup_path) {
        let mut base = root.to_path_buf();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            base.push(part);
            if part == unit {
                return Ok(base);
            }
            if part.starts_with("user@") && part.ends_with(".service") {
                break;
            }
        }
    }
    let dir = root.join(format!("user.slice/user-{uid}.slice/{unit}"));
    if dir.is_dir() {
        Ok(dir)
    } else {
        Err(format!(
            "no user systemd manager runs for user {uid}: {} does not exist",
            dir.display()
        ))
    }
}

/// The user whose manager this process uses. A process with two user IDs has no single manager:
/// the kernel checks its files as one user, and it was started by the other.
pub(crate) fn account() -> Result<u32, String> {
    let (real, effective) = (rustix::process::getuid(), rustix::process::geteuid());
    if real == effective {
        Ok(effective.as_raw())
    } else {
        Err(format!(
            "this process runs as user {} for user {}, so its systemd manager is not known",
            effective.as_raw(),
            real.as_raw()
        ))
    }
}

/// The stable runtime directory of this user on the host, for the effective user.
pub(crate) fn runtime_dir() -> PathBuf {
    Path::new("/run/user").join(rustix::process::geteuid().as_raw().to_string())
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
    reachable(&dir, &manager_runtime())?;
    // The existing root slice exposes the same property as the transient slices.
    // Query the running manager before any claim is recorded or any unit is submitted.
    let required = "the memory guard requires systemd 251 or newer with ControlGroupId";
    let reply = properties(
        &mut user_command("systemctl"),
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
fn reachable(dir: &Path, runtime: &Path) -> Result<(), String> {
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

/// The cgroup of this user's systemd manager, below the cgroup root: under it lives every slice
/// the queue makes.
pub fn manager_cgroup_path() -> String {
    let uid = rustix::process::geteuid().as_raw();
    format!("/user.slice/user-{uid}.slice/user@{uid}.service")
}

/// Whether this user has a systemd user manager that can make scopes: `systemd-run` is on the
/// path, and the manager's private socket exists.
pub fn available() -> bool {
    state().unwrap_or(false)
}

/// As [`available`], or why the manager's socket could not be checked, for a reader that must
/// not take an unread answer for "no".
pub fn state() -> Result<bool, String> {
    account()?;
    let socket = manager_runtime().join("systemd/private");
    let present = socket
        .try_exists()
        .map_err(|e| format!("{} could not be checked: {e}", socket.display()))?;
    Ok(present && on_path("systemd-run"))
}

/// `program`, a client such as `systemctl` or `busctl` that asks the user manager and starts no
/// payload. It looks only in the folder [`manager_runtime`] gives, because it loses the variables
/// that lead it elsewhere: an inherited bus address, and the switch that makes `systemctl` use that
/// address instead of the manager's own socket. All clients of one proof then ask one manager.
pub fn user_command(program: &str) -> Command {
    let mut cmd = Command::new(fastgate_base::executable::program(program));
    cmd.env(RUNTIME, manager_runtime())
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("SYSTEMCTL_FORCE_BUS");
    cmd
}

const RUNTIME: &str = "XDG_RUNTIME_DIR";

/// Carries the payload's own `XDG_RUNTIME_DIR` past `systemd-run`, which needs the manager's.
const CARRIED_RUNTIME: &str = "FASTGATE_GUARD_RUNTIME";

/// The bash line that gives a payload back the `XDG_RUNTIME_DIR` that [`start_scope`] carried, or
/// none when it had none.
pub(crate) const RESTORE_RUNTIME: &str = "if [[ -v FASTGATE_GUARD_RUNTIME ]]; then XDG_RUNTIME_DIR=$FASTGATE_GUARD_RUNTIME; else unset -v XDG_RUNTIME_DIR; fi; unset -v FASTGATE_GUARD_RUNTIME";

/// Points `cmd`, a `systemd-run --scope` with its environment already set, at the user manager. The
/// payload inherits that environment, so its startup shell must run [`RESTORE_RUNTIME`].
pub(crate) fn start_scope(cmd: &mut Command) {
    let set = cmd.get_envs().find(|(name, _)| *name == RUNTIME);
    let own = match set {
        Some((_, value)) => value.map(ToOwned::to_owned),
        None => std::env::var_os(RUNTIME),
    };
    match own {
        Some(own) => cmd.env(CARRIED_RUNTIME, own),
        None => cmd.env_remove(CARRIED_RUNTIME),
    };
    cmd.env(RUNTIME, manager_runtime());
}

/// The runtime folder of this user's systemd manager. In a test build `FG_TEST_MANAGER` can name
/// another one, such as a fake bus's. No other build reads that variable.
pub fn manager_runtime() -> PathBuf {
    #[cfg(any(test, feature = "test-scratch"))]
    if let Some(dir) = std::env::var_os("FG_TEST_MANAGER") {
        return dir.into();
    }
    runtime_dir()
}

fn on_path(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manager_client_uses_the_resolved_program_and_keeps_explicit_paths() {
        for name in ["systemctl", "busctl", "systemd-run", "/fixture/busctl"] {
            let expected = fastgate_base::executable::program(name);
            assert_eq!(user_command(name).get_program(), expected.as_os_str());
        }
    }

    #[test]
    fn a_manager_client_drops_every_variable_that_leads_to_another_manager() {
        let cmd = user_command("systemctl");
        let env: Vec<_> = cmd.get_envs().collect();
        for name in ["DBUS_SESSION_BUS_ADDRESS", "SYSTEMCTL_FORCE_BUS"] {
            assert!(env.contains(&(name.as_ref(), None)), "{name}: {env:?}");
        }
        let runtime = manager_runtime();
        assert!(env.contains(&(RUNTIME.as_ref(), Some(runtime.as_os_str()))));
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
            find_manager(root.path(), Some(session), 1000),
            Ok(manager.clone())
        );
        let started = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope\n";
        assert_eq!(find_manager(root.path(), Some(started), 1000), Ok(manager));
        assert!(
            find_manager(root.path(), Some(session), 1001).is_err(),
            "another user's manager is not there"
        );
    }

    /// `sudo` keeps the caller's cgroup, so user 1001 runs below user 1000's manager. A unit of
    /// 1001 that is missing there proves nothing.
    #[test]
    fn a_process_below_another_users_manager_finds_its_own_or_none() {
        let (root, _) = tree("cpu memory pids");
        let below = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.scope\n";
        assert!(find_manager(root.path(), Some(below), 1001).is_err());
        let own = root
            .path()
            .join("user.slice/user-1001.slice/user@1001.service");
        std::fs::create_dir_all(&own).expect("mkdir");
        assert_eq!(find_manager(root.path(), Some(below), 1001), Ok(own));
    }

    #[test]
    fn a_manager_is_reachable_only_through_its_bus_and_with_both_controllers() {
        let (_root, manager) = tree("cpu memory pids");
        let runtime = tempfile::tempdir().expect("temp");
        let no_bus = reachable(&manager, runtime.path()).expect_err("no bus");
        assert!(no_bus.contains("cannot be reached"), "{no_bus}");
        std::fs::write(runtime.path().join("bus"), "").expect("bus");
        assert_eq!(reachable(&manager, runtime.path()), Ok(()));
        let (_r, partial) = tree("cpu memory");
        assert!(
            reachable(&partial, runtime.path()).is_err(),
            "no pids controller"
        );
    }
}
