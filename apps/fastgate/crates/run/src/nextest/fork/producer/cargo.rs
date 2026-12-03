//! Identify the Cargo executable whose own bookkeeping the recorder can recognize.

use fastgate_observe::CargoBookkeeping;
use fastgate_process::process::capture::{ByteBudget, capture_case};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub(super) fn bookkeeping(cwd: &Path, program: &Path) -> Option<CargoBookkeeping> {
    if ["LD_PRELOAD", "LD_AUDIT", "LD_LIBRARY_PATH"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
    {
        return None;
    }
    let home = fastgate_process::cargo::home(
        cwd,
        std::env::var_os("CARGO_HOME"),
        std::env::var_os("HOME"),
    )?;
    CargoBookkeeping::capture(home, program.to_owned()).ok()
}

/// The PATH entry may be the rustup proxy. Re-resolve inside the trace before running it, so a
/// change to the selected toolchain cannot combine an old Cargo with the new build's evidence.
pub(super) fn executable(cwd: &Path, until: Instant) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").ok_or("no PATH to select Cargo")?;
    let binary = std::env::split_paths(&path)
        .map(|path| cwd.join(path).join("cargo"))
        .find(|path| {
            path.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .ok_or("Cargo was not found on PATH")?;
    let direct = binary.canonicalize().map_err(|why| why.to_string())?;
    match direct.file_name().and_then(|name| name.to_str()) {
        Some("cargo") => Ok(direct),
        Some("rustup") => rustup_cargo(cwd, &direct, until),
        _ => Err("Cargo on PATH is an unresolved tool wrapper".into()),
    }
}

fn rustup_cargo(cwd: &Path, rustup: &Path, until: Instant) -> Result<PathBuf, String> {
    let mut command = Command::new(rustup);
    command.current_dir(cwd).args(["which", "cargo"]);
    let output = capture_case(
        command,
        until,
        Duration::from_secs(2),
        ByteBudget::new(4096),
    )
    .map_err(|why| format!("unable to resolve Cargo from rustup: {why:?}"))?;
    if !output.status.success() || output.leaked || output.survivors {
        return Err("rustup did not name its current Cargo executable".into());
    }
    let path = String::from_utf8(output.stdout).map_err(|why| why.to_string())?;
    let path = Path::new(path.trim_end_matches('\n'));
    if !path.is_absolute() || path.file_name().and_then(|name| name.to_str()) != Some("cargo") {
        return Err("rustup returned an unresolved Cargo path".into());
    }
    path.canonicalize().map_err(|why| why.to_string())
}
