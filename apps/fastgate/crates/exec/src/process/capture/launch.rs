//! Start a captured workload under the scope and startup guard.

use super::Failed;
use crate::process::scope::{self, Descriptors};
use std::ffi::OsStr;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// The workload inherits the descriptors left open across exec.
pub(super) struct Launch {
    pub(super) isolated: bool,
    pub(super) input: Vec<u8>,
}

impl Launch {
    pub(super) fn inherited() -> Self {
        Self {
            isolated: false,
            input: Vec::new(),
        }
    }

    pub(super) fn into_input(self) -> Vec<u8> {
        self.input
    }

    /// The launcher for `command`: the startup shell, in `slice` when there is one, then this
    /// launch's words, then the tool. The tool's variables ride past the shell under carrier names.
    pub(super) fn command(
        &self,
        command: &Command,
        slice: Option<&scope::Slice>,
        marker: &Path,
        checker_arg: Option<usize>,
    ) -> Result<Command, Failed> {
        let (kept, removed) = carried(command)?;
        let names: Vec<_> = kept.iter().map(|(name, _)| *name).collect();
        let environment = scope::Environment {
            isolated: self.isolated,
            removed: &removed,
            descriptors: Descriptors::Inherit,
            compiler_checker_arg: checker_arg,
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
        for (index, (_, value)) in kept.into_iter().enumerate() {
            child.env(format!("FASTGATE_GUARD_V_{index}"), value);
        }
        child
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(child)
    }
}

/// The tool's variables to set, and those to remove, by names the startup shell can carry.
type Carried<'c> = (Vec<(&'c str, &'c OsStr)>, Vec<&'c str>);

fn carried(command: &Command) -> Result<Carried<'_>, Failed> {
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    for (key, value) in command.get_envs() {
        let name = key
            .to_str()
            .filter(|name| scope::valid_name(name))
            .ok_or_else(|| {
                Failed::Start("a tool environment key cannot be carried into the launcher".into())
            })?;
        match value {
            Some(value) => kept.push((name, value)),
            None => removed.push(name),
        }
    }
    Ok((kept, removed))
}
