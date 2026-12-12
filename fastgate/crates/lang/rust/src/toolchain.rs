//! The pinned Rust toolchain: where Cargo keeps its home, and the installed toolchain a lint tool
//! runs from, with Cargo's dispatch kept on it.

use fastgate_lint::language::Toolchain;
use fastgate_lint::run::invoke;
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Cargo treats an empty CARGO_HOME as unset and resolves a relative value from its cwd.
pub fn home(cwd: &Path, get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    get("CARGO_HOME")
        .filter(|path| !path.is_empty())
        .map(|path| cwd.join(path))
        .or_else(|| {
            let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
            get(home)
                .filter(|path| !path.is_empty())
                .map(|path| cwd.join(path).join(".cargo"))
        })
}

/// Looks up an effective environment name with the host's rules.
pub(crate) fn configured<'a>(env: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    env.get(key)
        .or_else(|| {
            if cfg!(windows) {
                env.iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(key))
                    .map(|(_, value)| value)
            } else {
                None
            }
        })
        .map(String::as_str)
}

/// A pinned toolchain's `bin` folder, which a lint tool runs from.
pub struct Launch {
    bin: PathBuf,
}

impl Launch {
    fn installed(&self, tool: Tool) -> Vec<PathBuf> {
        let names: &[&str] = match tool {
            Tool::Clippy => &["cargo", "cargo-clippy", "clippy-driver", "rustc"],
            _ => &["rustfmt", "cargo", "rustc"],
        };
        names.iter().map(|name| self.bin.join(name)).collect()
    }
}

impl Toolchain for Launch {
    fn program(&self, tool: Tool) -> PathBuf {
        self.bin.join(tool.executable())
    }

    fn files(&self, tool: Tool) -> Vec<PathBuf> {
        self.installed(tool)
    }

    fn apply(&self, command: &mut Command) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if let Ok(path) = std::env::join_paths(
            std::iter::once(self.bin.clone()).chain(std::env::split_paths(&path)),
        ) {
            command.env("PATH", path);
        }
        command
            .env("RUSTC", self.bin.join("rustc"))
            .env("RUSTC_WRAPPER", "")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER");
    }
}

/// The exact toolchain `rust-toolchain.toml` pins for the unit's folder, installed with every
/// program the unit's tool runs.
pub fn launch(unit: &Unit, root: &Path) -> invoke::Result<Launch> {
    let bad_pin = || {
        invoke::unreadable(
            unit,
            "requires an exact installed rust-toolchain.toml release",
        )
    };
    let channel = pin(&unit.cwd(root)).ok_or_else(bad_pin)?;
    let release = channel.split('-').next().unwrap_or_default();
    let mut version = release.split('.').map(str::parse::<u32>);
    let (Some(Ok(1)), Some(Ok(minor)), Some(Ok(_)), None) = (
        version.next(),
        version.next(),
        version.next(),
        version.next(),
    ) else {
        return Err(bad_pin());
    };
    if unit.tool == Tool::Clippy && minor < 97 {
        return Err(invoke::unreadable(
            unit,
            "requires Cargo 1.97 or newer to deny warnings without changing build flags",
        ));
    }
    let rustup = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| user_home().map(|home| home.join(".rustup")))
        .ok_or_else(bad_pin)?;
    let environment = if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    };
    let name = if channel == release {
        format!(
            "{channel}-{}-unknown-linux-{environment}",
            std::env::consts::ARCH
        )
    } else {
        channel
    };
    let bin = rustup.join("toolchains").join(name).join("bin");
    let launch = Launch { bin };
    if launch
        .installed(unit.tool)
        .iter()
        .all(|path| path.is_file())
    {
        Ok(launch)
    } else {
        Err(bad_pin())
    }
}

fn pin(cwd: &Path) -> Option<String> {
    let path = cwd
        .ancestors()
        .map(|directory| directory.join("rust-toolchain.toml"))
        .find(|path| path.exists())?;
    let doc = crate::inputs::document(&path).ok()??;
    let channel = doc.get("toolchain")?.get("channel")?.as_str()?;
    (!channel.is_empty()
        && channel
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)))
    .then(|| channel.to_owned())
}

fn user_home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_workspace_resolves_the_app_rust_pin() {
        let package = Path::new(env!("CARGO_MANIFEST_DIR"));
        let workspace = package.ancestors().nth(3).unwrap();
        assert!(
            workspace.join("rust-toolchain.toml").is_file(),
            "the app workspace declares its own Rust pin"
        );
        let expected = pin(workspace).expect("the workspace declares one exact Rust toolchain");
        assert_eq!(pin(package).as_deref(), Some(expected.as_str()));
    }
}
