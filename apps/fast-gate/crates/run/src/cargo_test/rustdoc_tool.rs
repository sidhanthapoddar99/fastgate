//! Resolve Cargo's effective rustdoc before installing the transcript wrapper.

use serde::Deserialize;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Deserialize)]
struct Config {
    build: Build,
}

#[derive(Deserialize)]
struct Build {
    jobs: u32,
    rustdoc: Option<toml::Spanned<String>>,
}

pub(super) fn resolve(cargo: &OsStr) -> io::Result<OsString> {
    if let Some(tool) =
        std::env::var_os("RUSTDOC").or_else(|| std::env::var_os("CARGO_BUILD_RUSTDOC"))
    {
        let tool = PathBuf::from(tool);
        return Ok(if is_config_relative(&tool) {
            std::env::current_dir()?.join(tool).into_os_string()
        } else {
            tool.into_os_string()
        });
    }

    // The query-only jobs override gives Cargo a build table even without a user config.
    // A successful table proves absence without interpreting an error as the default.
    let output = Command::new(cargo)
        .args([
            "-Z",
            "unstable-options",
            "--config",
            "build.jobs=1",
            "config",
            "get",
            "--show-origin",
            "build",
        ])
        .env("RUSTC_BOOTSTRAP", "1")
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "Cargo could not resolve its rustdoc configuration ({})",
            output.status
        )));
    }
    let unreadable = |_| io::Error::other("Cargo returned a non-UTF-8 build configuration");
    let text = std::str::from_utf8(&output.stdout).map_err(unreadable)?;
    let config: Config = toml::from_str(text)
        .map_err(|_| io::Error::other("Cargo returned an unreadable build configuration"))?;
    if config.build.jobs != 1 {
        return Err(io::Error::other(
            "Cargo omitted the rustdoc configuration probe",
        ));
    }
    let Some(tool) = config.build.rustdoc else {
        return Ok("rustdoc".into());
    };
    let path = Path::new(tool.get_ref());
    if !is_config_relative(path) {
        return Ok(path.as_os_str().to_owned());
    }
    // Cargo reports the defining file after the value. Decode the value through TOML
    // so a quoted path containing whitespace or a comment marker stays intact.
    let origin = text[tool.span().end..]
        .lines()
        .next()
        .and_then(|line| line.trim_start().strip_prefix("# "))
        .ok_or_else(|| io::Error::other("Cargo omitted the configured rustdoc path's origin"))?;
    if origin == "--config cli option" {
        return Ok(std::env::current_dir()?.join(path).into_os_string());
    }
    let source = Path::new(origin);
    let base = source
        .parent()
        .and_then(Path::parent)
        .filter(|base| base.is_absolute())
        .ok_or_else(|| {
            io::Error::other("Cargo reported an unknown origin for configured rustdoc")
        })?;
    Ok(base.join(path).into_os_string())
}

fn is_config_relative(path: &Path) -> bool {
    !path.is_absolute() && path.as_os_str().as_encoded_bytes().contains(&b'/')
}
