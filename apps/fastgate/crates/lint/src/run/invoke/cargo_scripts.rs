//! Prepare the declared scratch and environment of a recorded native Cargo check.

use super::{Ctx, Unit};
use fastgate_process::stable_temp::StableTemp;
use std::{path::Path, process::Command};

pub(super) fn claim(unit: &Unit, ctx: &Ctx<'_>) -> Option<StableTemp> {
    if !wants_script_recording(unit, ctx) {
        return None;
    }
    let home = fastgate_home::locate().ok()?;
    StableTemp::claim(&home.path, ctx.root, &format!("native-cargo:{}", unit.name)).ok()
}

fn wants_script_recording(unit: &Unit, ctx: &Ctx<'_>) -> bool {
    unit.launcher.is_empty()
        && unit.executable.is_none()
        && ctx
            .control
            .recording
            .is_some_and(|recording| recording.cargo_scripts() && recording.unavailable().is_none())
}

pub(super) fn environment(command: &mut Command, tmpdir: &Path) {
    command.env("TMPDIR", tmpdir);
    // The queue consumes these before starting its native worker. Cargo and its scripts
    // use the granted job count, but do not need the worker's per-run identity.
    for name in [
        "FASTGATE_LEASE",
        "FASTGATE_LEASE_SLOTS",
        "FASTGATE_LEASE_THREADS",
        "FASTGATE_LEASE_MEMORY",
        "FG_TEMP_CONTROL",
    ] {
        command.env_remove(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recorded_script_launch_drops_queue_identity_and_keeps_user_inputs() {
        let mut command = Command::new("cargo");
        command
            .env("FASTGATE_LEASE", "run-id")
            .env("FASTGATE_LEASE_SLOTS", "scope-one")
            .env("FASTGATE_LEASE_THREADS", "4")
            .env("FASTGATE_LEASE_MEMORY", "8192")
            .env("FG_TEMP_CONTROL", "/run/dir-that-changes")
            .env("TMPDIR", "/run/dir-that-changes/data")
            .env("CARGO_BUILD_JOBS", "4")
            .env("CFLAGS", "-g0")
            .env("FASTGATE_USER_SETTING", "kept");
        environment(&mut command, Path::new("/private/cargo-tmp"));
        let env = command
            .get_envs()
            .collect::<std::collections::BTreeMap<_, _>>();
        for key in [
            "FASTGATE_LEASE",
            "FASTGATE_LEASE_SLOTS",
            "FASTGATE_LEASE_THREADS",
            "FASTGATE_LEASE_MEMORY",
            "FG_TEMP_CONTROL",
        ] {
            assert_eq!(env.get(std::ffi::OsStr::new(key)), Some(&None));
        }
        for (name, value) in [
            ("TMPDIR", "/private/cargo-tmp"),
            ("CARGO_BUILD_JOBS", "4"),
            ("CFLAGS", "-g0"),
            ("FASTGATE_USER_SETTING", "kept"),
        ] {
            assert_eq!(
                env.get(std::ffi::OsStr::new(name)),
                Some(&Some(std::ffi::OsStr::new(value)))
            );
        }
    }
}
