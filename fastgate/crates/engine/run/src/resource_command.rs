//! Resource command construction shared by probes and launches.
use fastgate_workspace::config::keys::resource::{Bindings, ResourceCommand, ResourceDef};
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

pub(crate) fn environment() -> BTreeMap<String, String> {
    PASS.iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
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
        ("FG_ID", vars.id),
        ("FG_DIR", vars.dir),
        ("FG_PORT", vars.port),
        ("FG_OUTPUT", vars.output),
        ("FG_IDENTITY", vars.identity),
    ] {
        if let Some(value) = v {
            command.env(k, value);
        }
    }
    Ok(command)
}

pub(crate) fn identity(
    root: &Path,
    cmd: &ResourceCommand,
    program: &str,
    env: &BTreeMap<String, String>,
) -> Result<String, String> {
    use fastgate_exec::process::capture::Session;
    let command = command(root, cmd, program, env, &Bindings::default())?;
    let session =
        Session::under(None, |_| Ok(())).map_err(|_| "cannot supervise resource identity")?;
    let out = session
        .run(&command, std::time::Duration::from_secs(10), 16384)
        .map_err(|_| "resource identity failed or exceeded its limit")?;
    let value = out
        .stdout
        .strip_suffix("\r\n")
        .or_else(|| out.stdout.strip_suffix('\n'))
        .unwrap_or(&out.stdout);
    if out.code != Some(0) || value.is_empty() || value.contains(['\0', '\r', '\n']) {
        return Err("resource identity must return one nonempty line".into());
    }
    Ok(value.to_owned())
}

pub(crate) fn programs(
    root: &Path,
    spec: &ResourceDef,
    env: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    spec.commands()
        .map(|cmd| {
            let tool = &cmd.run.value[0];
            let search = cmd
                .env
                .get("PATH")
                .map(|v| &v.value)
                .or_else(|| env.get("PATH"))
                .ok_or("unknown command PATH")?;
            let path = fastgate_base::executable::which(root, search.as_ref(), tool)
                .ok_or_else(|| format!("could not locate resource command `{tool}`"))?;
            path.into_os_string()
                .into_string()
                .map_err(|_| "resource command path is not UTF-8".into())
        })
        .collect()
}
