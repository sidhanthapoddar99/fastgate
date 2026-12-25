//! How the commands of a service start: with which program, variables and folder.
use fastgate_workspace::config::keys::resource::{Bindings, ResourceCommand};
use std::{collections::BTreeMap, path::Path};

const PASS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_COLLATE",
    "LC_CTYPE",
    "TZ",
];

/// A shell and its evidence must search the same directories. Remove
/// private entries from the inherited resource environment before either
/// lookup. An empty search list must not become a search of the checkout.
pub(crate) fn inherited_search() -> Option<String> {
    let search = std::env::var("PATH").ok()?;
    let mut parts = std::env::split_paths(&search)
        .filter(|dir| !fastgate_base::forbidden(dir))
        .peekable();
    parts.peek()?;
    std::env::join_paths(parts).ok()?.into_string().ok()
}

pub(crate) fn environment() -> BTreeMap<String, String> {
    PASS.iter()
        .filter_map(|&k| {
            let value = if k == "PATH" {
                inherited_search()
            } else {
                std::env::var(k).ok()
            };
            value.map(|v| (k.to_owned(), v))
        })
        .collect()
}

pub(crate) fn command(
    root: &Path,
    cmd: &ResourceCommand,
    program: &str,
    env: &BTreeMap<String, String>,
    vars: &Bindings<'_>,
) -> Result<std::process::Command, String> {
    let mut command = std::process::Command::new(program);
    // The supervisor rebuilds a command from get_envs(), which omits env_clear().
    for (name, _) in std::env::vars_os() {
        command.env_remove(name);
    }
    command.current_dir(root).envs(env);
    for arg in cmd.run.value.iter().skip(1) {
        command.arg(vars.expand(arg)?);
    }
    for (k, v) in [("FASTGATE_DIR", vars.dir), ("FASTGATE_ENV", vars.output)] {
        if let Some(value) = v {
            command.env(k, value);
        }
    }
    if let Some(bytes) = vars.memory {
        command.env("FASTGATE_MEMORY", bytes.to_string());
    }
    Ok(command)
}

pub(crate) fn executable(
    root: &Path,
    search: &std::ffi::OsStr,
    name: &str,
) -> Option<std::path::PathBuf> {
    fastgate_base::executable::candidates(root, search, name)
        .find(|p| !fastgate_base::forbidden(p) && fastgate_base::executable::is_executable(p))
}

/// The full path of the program that `cmd` starts with the variables `env`.
pub(crate) fn program(
    root: &Path,
    cmd: &ResourceCommand,
    env: &BTreeMap<String, String>,
) -> Result<String, String> {
    let tool = &cmd.run.value[0];
    let search = env.get("PATH").ok_or("unknown command PATH")?;
    let path = executable(root, search.as_ref(), tool).ok_or_else(|| {
        format!("could not locate resource command `{tool}` on its permitted PATH")
    })?;
    path.into_os_string()
        .into_string()
        .map_err(|_| "resource command path is not UTF-8".into())
}

/// Only an option assignment splits at equals. A positional filename
/// such as stop=blue.sh is one path, including the equals sign.
pub(crate) fn operand(arg: &str) -> (&str, &str) {
    if let Some((flag, value)) = arg.split_once('=')
        && flag.starts_with('-')
        && !flag.contains(['/', '\\', ' '])
    {
        (&arg[..flag.len() + 1], value)
    } else {
        ("", arg)
    }
}

/// The checkout-relative tree reserved for resource state, if any.
pub(crate) fn private_area(root: &Path, home: &Path) -> Option<std::path::PathBuf> {
    fastgate_store::Area::Resources
        .path(home)
        .strip_prefix(root)
        .ok()
        .map(Path::to_owned)
}

/// A value that the service gets only when it starts is not known at lookup. A word with one stays as
/// it is written.
pub(crate) fn evidence_words(cmd: &ResourceCommand, vars: &Bindings<'_>) -> Vec<String> {
    cmd.run
        .value
        .iter()
        .map(|word| vars.expand(word).unwrap_or_else(|_| word.clone()))
        .collect()
}
