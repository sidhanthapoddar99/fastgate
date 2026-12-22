//! Resource command construction shared by probes and launches.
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
    if let Some(body) = crate::verdict_cache::shell_source(&cmd.run.value)
        && Bindings::default().expand(body).is_err()
    {
        return Err("pass resource values to shell code through the environment".into());
    }
    let mut command = std::process::Command::new(program);
    // The supervisor rebuilds a command from get_envs(), which omits env_clear().
    for (name, _) in std::env::vars_os() {
        command.env_remove(name);
    }
    command.current_dir(root).envs(env);
    for (key, val) in &cmd.env {
        command.env(key, vars.expand(&val.value)?);
    }
    for arg in cmd.run.value.iter().skip(1) {
        command.arg(vars.expand(arg)?);
    }
    for (k, v) in [
        ("FASTGATE_ID", vars.id),
        ("FASTGATE_GENERATION", vars.generation),
        ("FASTGATE_DIR", vars.dir),
        ("FASTGATE_PREPARED", vars.prepared),
        ("FASTGATE_PORT", vars.port),
        ("FASTGATE_ENV", vars.output),
        ("FASTGATE_IDENTITY", vars.identity),
    ] {
        if let Some(value) = v {
            command.env(k, value);
        }
    }
    if let Some(bytes) = vars.memory {
        command.env("FASTGATE_MEMORY", bytes.to_string());
    }
    Ok(command)
}

/// The answer of an identity probe, or everything it printed when that is not one line.
pub(crate) fn identity(
    command: &std::process::Command,
    session: &fastgate_exec::process::capture::Session,
    remaining: std::time::Duration,
    check: fastgate_exec::process::capture::WorkCheck<'_>,
) -> Result<Result<String, String>, String> {
    let limit = remaining.min(std::time::Duration::from_secs(10));
    let out = match session.run_checked(command, limit, 16384usize, Some(check)) {
        Ok(out) => out,
        Err(fastgate_exec::process::capture::Failed::InvalidText) => return Ok(Err(String::new())),
        Err(_) => return Err("resource identity failed or exceeded its limit".into()),
    };
    let value = out
        .stdout
        .strip_suffix("\r\n")
        .or_else(|| out.stdout.strip_suffix('\n'))
        .unwrap_or(&out.stdout);
    if out.code != Some(0) || value.is_empty() || value.contains(['\0', '\r', '\n']) {
        return Ok(Err(out.stdout + &out.stderr));
    }
    Ok(Ok(value.to_owned()))
}

pub(crate) fn executable(
    root: &Path,
    search: &std::ffi::OsStr,
    name: &str,
) -> Option<std::path::PathBuf> {
    fastgate_base::executable::candidates(root, search, name)
        .find(|p| !fastgate_base::forbidden(p) && fastgate_base::executable::is_executable(p))
}

pub(crate) fn program(
    root: &Path,
    cmd: &ResourceCommand,
    env: &BTreeMap<String, String>,
    vars: &Bindings<'_>,
) -> Result<String, String> {
    let tool = &cmd.run.value[0];
    let search = cmd
        .env
        .get("PATH")
        .map(|v| {
            vars.expand(&v.value)
                .map_err(|_| "resource PATH depends on instance values")
        })
        .transpose()?;
    let search = search
        .as_ref()
        .or_else(|| env.get("PATH"))
        .ok_or("unknown command PATH")?;
    let path = executable(root, search.as_ref(), tool).ok_or_else(|| {
        format!("could not locate resource command `{tool}` on its permitted PATH")
    })?;
    path.into_os_string()
        .into_string()
        .map_err(|_| "resource command path is not UTF-8".into())
}

/// What the programs of a step are looked up with: `env` and each of the step's own values that is
/// the same for every copy. A folder, a port or an ID of one copy chooses no version of a program,
/// so a version manager is asked without them.
pub(crate) fn lookup_environment(
    cmd: &ResourceCommand,
    env: &BTreeMap<String, String>,
    vars: &Bindings<'_>,
) -> Result<BTreeMap<String, String>, String> {
    let alike = Bindings {
        identity: vars.identity,
        memory: vars.memory,
        ..Bindings::default()
    };
    let mut known = env.clone();
    for (name, value) in &cmd.env {
        if let Ok(value) = alike.expand(&value.value) {
            known.insert(name.clone(), value);
        } else if name == "PATH" {
            return Err("resource PATH depends on instance values".into());
        }
    }
    Ok(known)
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

/// Return the checkout-relative tree reserved for resource state, if any.
pub(crate) fn private_area(root: &Path, home: &Path) -> Option<std::path::PathBuf> {
    fastgate_store::Area::Resources
        .path(home)
        .strip_prefix(root)
        .ok()
        .map(Path::to_owned)
}

/// Per-instance bindings have no value at lookup. Keep each such operand
/// literal and still expand any fully known names and escaped braces.
pub(crate) fn evidence_words(cmd: &ResourceCommand, vars: &Bindings<'_>) -> Vec<String> {
    cmd.run
        .value
        .iter()
        .map(|word| vars.expand(word).unwrap_or_else(|_| word.clone()))
        .collect()
}
