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
    let carried = carried(command)?;
    let names: Vec<_> = carried.kept.iter().map(|(name, _)| *name).collect();
    let environment = scope::Environment {
        isolated: false,
        removed: &carried.removed,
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
    for name in carried.unnamed {
        child.env_remove(name);
    }
    for (index, (_, value)) in carried.kept.into_iter().enumerate() {
        child.env(format!("FASTGATE_GUARD_V_{index}"), value);
    }
    child
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(child)
}

/// The tool's variables: to set and to remove by names that the startup shell can carry, and those
/// to remove whose names mean nothing to a shell.
#[derive(Default)]
struct Carried<'c> {
    kept: Vec<(&'c str, &'c OsStr)>,
    removed: Vec<&'c str>,
    unnamed: Vec<&'c OsStr>,
}

fn carried(command: &Command) -> Result<Carried<'_>, Failed> {
    let mut carried = Carried::default();
    for (key, value) in command.get_envs() {
        let name = key.to_str().filter(|name| scope::valid_name(name));
        match (name, value) {
            (Some(name), Some(value)) => carried.kept.push((name, value)),
            (Some(name), None) => carried.removed.push(name),
            (None, None) => carried.unnamed.push(key),
            (None, Some(_)) => {
                let why = "a tool environment key cannot be carried into the launcher";
                return Err(Failed::Start(why.into()));
            }
        }
    }
    Ok(carried)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell exports a function under such a name, and many Linux systems export one for everybody.
    #[test]
    fn a_name_that_no_shell_can_unset_never_reaches_the_shell() {
        let folder = tempfile::tempdir().unwrap();
        let mut command = Command::new("true");
        command.env_remove("BASH_FUNC_which%%").env_remove("PLAIN");
        let started = launcher(&command, None, folder.path()).unwrap_or_else(|_| panic!("starts"));
        let removed: Vec<_> = started
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .collect();
        assert_eq!(removed, [(OsStr::new("BASH_FUNC_which%%"), None)]);
        command.env("my-mode", "1");
        assert!(launcher(&command, None, folder.path()).is_err());
    }
}
