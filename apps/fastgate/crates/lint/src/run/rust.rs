//! Resolve a project's installed Rust toolchain and keep Cargo's dispatch on it.

mod clippy;
mod format;
mod metadata;

pub(super) use clippy::run as clippy;
pub use clippy::target_dir as clippy_target_dir;
pub(super) use format::run as format;
pub(super) use format::sources as format_sources;
pub use format::{RustfmtEdition, RustfmtSource};

use super::invoke;
use crate::{Tool, Unit};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) struct Launch {
    bin: PathBuf,
}

impl Launch {
    pub(super) fn program(&self, tool: Tool) -> PathBuf {
        self.bin.join(tool.executable())
    }

    pub(super) fn files(&self, tool: Tool) -> Vec<PathBuf> {
        let names: &[&str] = match tool {
            Tool::Clippy => &["cargo", "cargo-clippy", "clippy-driver", "rustc"],
            _ => &["rustfmt", "cargo", "rustc"],
        };
        names.iter().map(|name| self.bin.join(name)).collect()
    }

    pub(super) fn apply(&self, command: &mut Command) {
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

pub(super) fn launch(unit: &Unit, root: &Path) -> invoke::Result<Launch> {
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
        .or_else(|| home().map(|home| home.join(".rustup")))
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
    if launch.files(unit.tool).iter().all(|path| path.is_file()) {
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
    let doc = crate::inputs::rust::document(&path).ok()??;
    let channel = doc.get("toolchain")?.get("channel")?.as_str()?;
    (!channel.is_empty()
        && channel
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)))
    .then(|| channel.to_owned())
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_workspace_and_parity_resolve_the_same_checkout_rust_pin() {
        let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(4)
            .unwrap();
        let expected = pin(checkout).expect("the checkout declares one exact Rust toolchain");
        for root in ["apps/fastgate", "tools/parity"] {
            assert_eq!(
                pin(&checkout.join(root)).as_deref(),
                Some(expected.as_str()),
                "{root}"
            );
        }
    }
}
