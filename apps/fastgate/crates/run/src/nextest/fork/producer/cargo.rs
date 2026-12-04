//! Identify the installed Cargo and rustc pair whose execution the producer can prove.

use fastgate_observe::{Act, CargoBookkeeping, QuestionLog};
use fastgate_process::process::capture::{ByteBudget, RecorderGroup, capture_case};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Toolchain {
    cargo: Image,
    rustc: Image,
    proxy: Option<PathBuf>,
}

impl Toolchain {
    pub(super) fn select(
        cwd: &Path,
        until: Instant,
        group: Option<&RecorderGroup>,
    ) -> Result<Self, String> {
        let path = std::env::var_os("PATH").ok_or("no PATH to select Cargo and rustc")?;
        let rustup = std::env::var_os("RUSTUP_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join(".rustup")))
            .ok_or("the installed Rustup home is unknown")?;
        Self::resolve(cwd, &path, &rustup, until, group)
    }

    fn resolve(
        cwd: &Path,
        path: &OsStr,
        rustup: &Path,
        until: Instant,
        group: Option<&RecorderGroup>,
    ) -> Result<Self, String> {
        let cargo = on_path(cwd, path, "cargo")?
            .canonicalize()
            .map_err(display)?;
        let rustc_entry = on_path(cwd, path, "rustc")?;
        let rustc = rustc_entry.canonicalize().map_err(display)?;
        let (cargo, rustc, proxy) = if cargo == rustc
            && cargo.file_name() == Some("rustup".as_ref())
        {
            let home = cargo_home(cwd).ok_or("Cargo's home is unknown")?;
            if home.join("bin/rustup").canonicalize().ok().as_ref() != Some(&cargo) {
                return Err("Cargo and rustc on PATH do not use the installed Rustup proxy".into());
            }
            (
                rustup_which(cwd, &cargo, "cargo", until, group)?,
                rustup_which(cwd, &cargo, "rustc", until, group)?,
                Some(rustc_entry),
            )
        } else {
            (cargo, rustc, None)
        };
        let bin = installed_bin(rustup, &cargo, &rustc)?;
        Ok(Self {
            cargo: Image::read(bin.join("cargo"))?,
            rustc: Image::read(bin.join("rustc"))?,
            proxy,
        })
    }

    pub(super) fn cargo(&self) -> &Path {
        &self.cargo.path
    }

    /// Metadata and no-run each execute the pinned Cargo. A compiler exec after the latter
    /// binds the recorded build to the same installation, rather than a probe before Cargo.
    pub(super) fn observed(&self, log: &QuestionLog) -> bool {
        if !self.cargo.live() || !self.rustc.live() {
            return false;
        }
        let mut cargo = 0;
        let mut compiled = false;
        for q in log
            .questions()
            .iter()
            .filter(|q| q.act == Act::Exec && q.outcome.is_ok())
        {
            let path = q.base.directory().join(&q.path);
            if path == self.cargo.path {
                cargo += 1;
            } else if path == self.rustc.path {
                compiled |= cargo == 2;
            } else if path.file_name() == Some("cargo".as_ref())
                || (path.file_name() == Some("rustc".as_ref())
                    && self.proxy.as_ref() != Some(&path))
            {
                return false;
            }
        }
        cargo == 2 && compiled
    }
}

fn on_path(cwd: &Path, path: &OsStr, tool: &str) -> Result<PathBuf, String> {
    std::env::split_paths(path)
        .map(|dir| cwd.join(dir).join(tool))
        .find(|path| {
            path.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .ok_or_else(|| format!("{tool} was not found on PATH"))
}

fn installed_bin(rustup: &Path, cargo: &Path, rustc: &Path) -> Result<PathBuf, String> {
    let toolchains = rustup.join("toolchains").canonicalize().map_err(display)?;
    let relative = cargo.strip_prefix(toolchains).map_err(display)?;
    let mut components = relative.components();
    let (
        Some(Component::Normal(toolchain)),
        Some(Component::Normal(bin)),
        Some(Component::Normal(cargo_name)),
        None,
    ) = (
        components.next(),
        components.next(),
        components.next(),
        components.next(),
    )
    else {
        return Err("Cargo on PATH does not belong to an installed Rustup toolchain".into());
    };
    let directory = cargo.parent().ok_or("Cargo has no containing directory")?;
    if bin != "bin" || cargo_name != "cargo" || rustc != directory.join("rustc") {
        return Err("Cargo and rustc on PATH are not from the same installed toolchain".into());
    }
    let installed = rustup.join("toolchains").join(toolchain);
    verify_manifest(&installed, "cargo")?;
    verify_manifest(&installed, "rustc")?;
    Ok(directory.to_owned())
}

fn verify_manifest(toolchain: &Path, tool: &str) -> Result<(), String> {
    let runtime = if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    };
    let name = format!(
        "manifest-{tool}-{}-unknown-linux-{runtime}",
        std::env::consts::ARCH
    );
    let path = toolchain.join("lib/rustlib").join(name);
    let mut manifest = String::new();
    File::open(path)
        .map_err(display)?
        .take(32 * 1024)
        .read_to_string(&mut manifest)
        .map_err(display)?;
    let expected = format!("file:bin/{tool}");
    manifest
        .lines()
        .any(|line| line == expected)
        .then_some(())
        .ok_or_else(|| format!("the installed Rustup manifest does not name {tool}"))
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Image {
    path: PathBuf,
    revision: Revision,
}

impl Image {
    fn read(path: PathBuf) -> Result<Self, String> {
        let mut image = File::open(&path).map_err(display)?;
        let revision = Revision::read(image.metadata().map_err(display)?)?;
        let mut magic = [0; 4];
        image.read_exact(&mut magic).map_err(display)?;
        let selected = Self { path, revision };
        if magic == *b"\x7fELF" && selected.live() {
            Ok(selected)
        } else {
            Err("the installed Rust compiler or Cargo executable could not be pinned".into())
        }
    }

    fn live(&self) -> bool {
        self.path
            .symlink_metadata()
            .ok()
            .and_then(|metadata| Revision::read(metadata).ok())
            .as_ref()
            == Some(&self.revision)
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Revision {
    identity: (u64, u64),
    changed: (i64, i64),
}

impl Revision {
    fn read(meta: fs::Metadata) -> Result<Self, String> {
        if !meta.is_file() || meta.mode() & 0o111 == 0 {
            return Err("the selected Rust tool is not a regular executable".into());
        }
        Ok(Self {
            identity: (meta.dev(), meta.ino()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}

pub(super) fn bookkeeping(cwd: &Path, program: &Path) -> Option<CargoBookkeeping> {
    if ["LD_PRELOAD", "LD_AUDIT", "LD_LIBRARY_PATH"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
    {
        return None;
    }
    CargoBookkeeping::capture(cargo_home(cwd)?, program.to_owned()).ok()
}

fn cargo_home(cwd: &Path) -> Option<PathBuf> {
    fastgate_process::cargo::home(
        cwd,
        std::env::var_os("CARGO_HOME"),
        std::env::var_os("HOME"),
    )
}

fn rustup_which(
    cwd: &Path,
    rustup: &Path,
    tool: &str,
    until: Instant,
    group: Option<&RecorderGroup>,
) -> Result<PathBuf, String> {
    let mut command = match group {
        Some(group) => group.command(rustup).map_err(display)?,
        None => Command::new(rustup),
    };
    command.current_dir(cwd).args(["which", tool]);
    let output = capture_case(
        command,
        until,
        Duration::from_secs(2),
        ByteBudget::new(4096),
    )
    .map_err(|why| format!("unable to resolve {tool} from rustup: {why:?}"))?;
    if !output.status.success() || output.leaked || output.survivors {
        return Err(format!("rustup did not name its current {tool} executable"));
    }
    let path = String::from_utf8(output.stdout).map_err(display)?;
    let path = Path::new(path.trim_end_matches('\n'));
    if !path.is_absolute() || path.file_name() != Some(tool.as_ref()) {
        return Err(format!("rustup returned an unresolved {tool} path"));
    }
    path.canonicalize().map_err(display)
}

fn display(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests;
