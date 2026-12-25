//! Start a captured workload under the scope and startup guard.

use super::Failed;
use crate::isolation::systemd::scope;
use std::ffi::OsStr;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// The launcher for `command`: the startup shell, in `slice` when there is one, then the tool,
/// which inherits the descriptors left open across exec. The tool's variables ride past the shell
/// under carrier names. The input pipe carries only the shell's start word.
pub(super) fn launcher(
    command: &Command,
    slice: Option<&scope::Slice>,
    marker: &Path,
) -> Result<Command, Failed> {
    let (kept, removed, dropped) = carried(command)?;
    let names: Vec<_> = kept.iter().map(|(name, _)| *name).collect();
    let environment = scope::Environment {
        isolated: false,
        removed: &removed,
    };
    let prefix =
        scope::startup_prefix(slice, marker, &names, environment).map_err(Failed::Start)?;
    let mut child = Command::new(&prefix[0]);
    child
        .args(&prefix[1..])
        .process_group(0)
        .arg(command.get_program())
        .args(command.get_args());
    if let Some(cwd) = command.get_current_dir() {
        child.current_dir(cwd);
    }
    for key in dropped {
        child.env_remove(key);
    }
    for (index, (_, value)) in kept.into_iter().enumerate() {
        child.env(format!("FASTGATE_GUARD_V_{index}"), value);
    }
    child
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(child)
}

/// The tool's variables to set, the valid names to unset in the startup shell, and every key to
/// remove from the launcher's own inherited environment (including non-identifier keys).
type Carried<'c> = (Vec<(&'c str, &'c OsStr)>, Vec<&'c str>, Vec<&'c OsStr>);

fn carried(command: &Command) -> Result<Carried<'_>, Failed> {
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    let mut dropped = Vec::new();
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => {
                let name = key
                    .to_str()
                    .filter(|name| scope::valid_name(name))
                    .ok_or_else(|| {
                        Failed::Start(
                            "a tool environment key cannot be carried into the launcher".into(),
                        )
                    })?;
                kept.push((name, value));
            }
            None => {
                dropped.push(key);
                if let Some(name) = key.to_str().filter(|name| scope::valid_name(name)) {
                    removed.push(name);
                }
            }
        }
    }
    Ok((kept, removed, dropped))
}
