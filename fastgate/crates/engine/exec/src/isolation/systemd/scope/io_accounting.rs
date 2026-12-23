//! Exact write accounting for target scopes: whether the user manager delegates `io`, and when it
//! does not, the drop-in that would make it, installed only through the opt-in installer.

use crate::capabilities::writes::{Accounting, DropIn, NEXT_START, Placed};
use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

#[doc(hidden)]
pub const INSTALLER: &str = include_str!("io_install.py");

const DROP_IN: &str = "60-fastgate-io-accounting.conf";

/// Whether this is a test build, which never changes the computer it runs on.
const TESTED: bool = cfg!(any(test, feature = "test-scratch"));

/// A test build's stand-in for this computer, which `FG_TEST_IO_HOST` names: a folder with the
/// controllers of the `kernel`, of the live `manager` and of its `configured` unit, and the files
/// `drop-in` and `started`, which stand for the drop-in and the manager's start by their times.
pub(super) fn stand_in() -> Option<PathBuf> {
    let named = TESTED.then(|| std::env::var_os("FG_TEST_IO_HOST"));
    named.flatten().map(PathBuf::from)
}

pub fn install(path: &str, content: &str) -> io::Result<ExitStatus> {
    // Whoever answers the question in a test, nothing asks for a real password: a test build
    // starts only the stand-in that `FG_TEST_SUDO` names.
    let sudo = match TESTED {
        true => std::env::var_os("FG_TEST_SUDO")
            .ok_or_else(|| io::Error::other("a test build changes no system file"))?,
        false => "/usr/bin/sudo".into(),
    };
    fastgate_base::launch::status(Command::new(sudo).args([
        "--",
        "/usr/bin/python3",
        "-I",
        "-S",
        "-c",
        INSTALLER,
        path,
        content,
    ]))
}

/// How the live user manager counts a scope's writes, with the drop-in that would make them exact.
pub(crate) fn accounting() -> Accounting {
    let unit = own_unit();
    if super::io_available() {
        return Accounting::Exact;
    }
    match propose(&unit) {
        Ok(None) if placed() == Placed::Waits => Accounting::Fallback {
            reason: format!("the change is in place and waits for your next login: {NEXT_START}"),
            fix: None,
        },
        Ok(fix) => Accounting::Fallback {
            reason: "the live user manager does not expose io".to_owned(),
            fix,
        },
        Err(reason) => Accounting::Fallback { reason, fix: None },
    }
}

/// This user's systemd manager.
fn own_unit() -> String {
    let uid = rustix::process::getuid().as_raw();
    format!("user@{uid}.service")
}

/// Where the drop-in for `unit` goes.
fn path_for(unit: &str) -> String {
    format!("/etc/systemd/system/{unit}.d/{DROP_IN}")
}

/// Where the drop-in for this user's manager goes.
pub(crate) fn own_path() -> std::path::PathBuf {
    path_for(&own_unit()).into()
}

/// Whether the drop-in is in place, and whether this user's manager started after it.
pub(crate) fn placed() -> Placed {
    if let Some(host) = stand_in() {
        return placed_at(&host.join("drop-in"), &host.join("started"));
    }
    let runtime = crate::isolation::systemd::cgroup::manager::manager_runtime();
    // A test's own manager has nothing to do with this computer's drop-in.
    #[cfg(any(test, feature = "test-scratch"))]
    if std::env::var_os("FG_TEST_MANAGER").is_some() {
        return Placed::No;
    }
    placed_at(&own_path(), &runtime.join("systemd/private"))
}

/// The manager makes `socket` when it starts and never after. A socket that cannot be read says
/// nothing against a start before the drop-in, which is how it is right after an install.
fn placed_at(drop_in: &Path, socket: &Path) -> Placed {
    let made = |path: &Path| std::fs::symlink_metadata(path).and_then(|meta| meta.modified());
    match (made(drop_in), made(socket)) {
        (Err(_), _) => Placed::No,
        (Ok(placed), Ok(started)) if started > placed => Placed::Stands,
        (Ok(_), _) => Placed::Waits,
    }
}

pub(crate) fn install_drop_in(fix: &DropIn) -> io::Result<()> {
    let code = install(&fix.path, &fix.content)?;
    if code.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "systemd fix exited {code}; inspect {} and the system manager reload",
            fix.path
        )))
    }
}

fn controllers(path: &Path) -> Result<BTreeSet<String>, String> {
    std::fs::read_to_string(path)
        .map_err(|error| format!("{}: {error}", path.display()))
        .and_then(|value| parse(&value))
}

fn parse(value: &str) -> Result<BTreeSet<String>, String> {
    let names: BTreeSet<_> = value.split_whitespace().map(str::to_owned).collect();
    if names.iter().all(|name| {
        name.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    }) {
        Ok(names)
    } else {
        Err("systemd returned an invalid controller name".into())
    }
}

fn propose(unit: &str) -> Result<Option<DropIn>, String> {
    let host = stand_in();
    let kernel = host.as_ref().map_or_else(
        || Path::new(crate::isolation::systemd::cgroup::ROOT).join("cgroup.controllers"),
        |host| host.join("kernel"),
    );
    if !controllers(&kernel)?.contains("io") {
        return Err("the kernel's root cgroup does not provide io".into());
    }
    let names = match host {
        Some(host) => controllers(&host.join("configured"))?,
        None => configured(unit)?,
    };
    if names.is_empty() {
        return Err(format!("systemd reported no controllers for {unit}"));
    }
    Ok(from_controllers(unit, names))
}

/// The controllers systemd's settings give `unit`, from its next start on.
fn configured(unit: &str) -> Result<BTreeSet<String>, String> {
    let out = fastgate_base::launch::output(Command::new("systemctl").args([
        "show",
        "--property=DelegateControllers",
        "--value",
        "--",
        unit,
    ]))
    .map_err(|error| format!("systemctl: {error}"))?;
    if !out.status.success() {
        return Err(format!(
            "systemctl could not read the controllers of {unit}"
        ));
    }
    let configured = std::str::from_utf8(&out.stdout)
        .map_err(|_| "systemd did not return controller names as UTF-8")?;
    parse(configured)
}

fn from_controllers(unit: &str, mut names: BTreeSet<String>) -> Option<DropIn> {
    if !names.insert("io".to_owned()) {
        // A restart or an ancestor of the user manager may be all that needs attention.
        return None;
    }
    let names = names.into_iter().collect::<Vec<_>>().join(" ");
    Some(DropIn {
        path: path_for(unit),
        content: format!("[Service]\nDelegate={names}\n"),
        reload: "sudo systemctl daemon-reload",
        takes_effect: "It works after your next login: restart the computer, or log out of every \
                       session and in again.",
    })
}

#[cfg(test)]
mod tests;
