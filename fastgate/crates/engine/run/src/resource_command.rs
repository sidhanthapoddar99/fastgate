//! Resource command construction shared by probes and launches.
use fastgate_cache::declared::{Which, manager_reads};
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
    if vars.values.is_none()
        && let Some(body) = crate::verdict_cache::shell_source(&cmd.run.value)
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

/// What the programs of a step are looked up with.
pub(crate) struct Lookup {
    /// The variables that are the same for every copy of the resource.
    pub(crate) env: BTreeMap<String, String>,
    /// A variable with a value of its own for each copy that a version manager can choose by.
    open: Option<String>,
}

impl Lookup {
    /// `env` and the step's own values. A folder, a port or an ID of one copy says nothing of a
    /// program's version, so a value that holds one is left out.
    pub(crate) fn new(
        cmd: &ResourceCommand,
        env: &BTreeMap<String, String>,
        vars: &Bindings<'_>,
    ) -> Result<Self, String> {
        let alike = Bindings {
            identity: vars.identity,
            memory: vars.memory,
            values: vars.values,
            ..Bindings::default()
        };
        let (mut env, mut open) = (env.clone(), None);
        for (name, value) in &cmd.env {
            if let Ok(value) = alike.expand(&value.value) {
                env.insert(name.clone(), value);
            } else if name == "PATH" {
                return Err("resource PATH depends on instance values".into());
            } else if manager_reads(name) {
                open = Some(name.clone());
            }
        }
        Ok(Self { env, open })
    }

    /// Asks a version manager through `ask`, unless each copy could get another answer.
    pub(crate) fn which<'a>(
        &'a self,
        ask: &'a Which<'a>,
    ) -> impl Fn(&Path, &str) -> Result<Option<String>, String> + Sync + 'a {
        |manager, name| match &self.open {
            Some(variable) => Err(format!("`{variable}` is different for each copy")),
            None => ask(manager, name),
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::de::Sourced;

    /// The choice of a version manager is open only when a variable that a manager reads has another
    /// value for each copy.
    #[test]
    fn only_a_variable_that_a_manager_reads_leaves_its_choice_open_for_each_copy() {
        let mut wrong = Vec::new();
        for (name, value, open) in [
            ("HOME", "{dir}/own", true),
            ("MISE_DATA_DIR", "{dir}/own", true),
            ("PYENV_VERSION", "{port}", true),
            ("STATE", "{dir}/own", false),
            ("HOME", "/the/same", false),
            ("MISE_DATA_DIR", "/the/{identity}", false),
        ] {
            let own = value.contains("{dir}") || value.contains("{port}");
            let env = [(name.to_owned(), Sourced::default_value(value.to_owned()))];
            let step = ResourceCommand {
                run: Sourced::default_value(vec!["keep".into()]),
                env: env.into(),
                background: None,
            };
            let vars = Bindings {
                identity: Some("one"),
                dir: Some("/private"),
                ..Bindings::default()
            };
            let lookup = Lookup::new(&step, &BTreeMap::new(), &vars).unwrap();
            let ask = |_: &Path, _: &str| Ok(Some("chosen".to_owned()));
            let told = lookup.which(&ask)(Path::new("mise"), "keep");
            let right = match &told {
                Ok(told) => !open && told.as_deref() == Some("chosen"),
                Err(why) => open && why.contains(&format!("`{name}`")),
            };
            // A value that all copies share is one that the manager is asked with.
            if !right || lookup.env.contains_key(name) == own {
                wrong.push(format!("{name}={value}: {told:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("; "));
    }
}

#[cfg(all(test, unix))]
mod probe_tests {
    use super::*;

    /// Bytes that are no text, a failure, silence and a second line are all no answer, and none is an
    /// error of fastgate's own.
    #[test]
    fn only_one_line_of_a_probe_that_ends_well_is_an_identity() {
        if crate::test_process::reran() {
            return;
        }
        let session = fastgate_exec::process::capture::Session::new().unwrap();
        let limit = std::time::Duration::from_secs(60);
        for (script, expected) in [
            ("printf 'version-1\\n'", Ok("version-1")),
            ("printf 'version-1\\r\\n'", Ok("version-1")),
            ("printf '\\377'", Err("")),
            ("echo said; echo why >&2; exit 1", Err("said\nwhy\n")),
            ("true", Err("")),
            ("printf 'one\\ntwo\\n'", Err("one\ntwo\n")),
        ] {
            let mut command = std::process::Command::new("sh");
            command.args(["-c", script]);
            let said = identity(&command, &session, limit, &|_, _, allow| allow());
            let expected = expected.map(str::to_owned).map_err(str::to_owned);
            assert_eq!(said, Ok(expected), "{script}");
        }
    }
}
