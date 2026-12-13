//! Workload inputs shared by the cache lookup and the launcher.

use super::{Request, Share};
use crate::language::Languages;
use crate::process::{Launcher, redact::Redactor};
use fastgate_base::env::{fixed_locale, fold_name, is_locale_name};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_workspace::config::Config;
use std::collections::{BTreeMap, BTreeSet};
use std::{ffi::OsStr, path::Path};

/// Whether fastgate's fixed `LC_ALL` must be dropped for a workload because its own `env` sets
/// another locale variable (`LANG`, `LANGUAGE`, or `LC_*`) without setting `LC_ALL` and
/// `[cache] pass-env` does not list `LC_ALL`.
pub(super) fn drops_fixed_locale(own: &BTreeMap<String, String>, pass_env: &[String]) -> bool {
    hides_locale(own, pass_env, own.keys())
}

/// Whether fastgate's fixed `LC_ALL` would hide a locale variable among `asked`, when neither
/// `configured` nor `pass_env` names `LC_ALL` itself.
fn hides_locale<'a>(
    configured: &BTreeMap<String, String>,
    pass_env: &[String],
    mut asked: impl Iterator<Item = &'a String>,
) -> bool {
    fixed_locale().is_some()
        && !configured
            .keys()
            .chain(pass_env)
            .any(|name| fold_name(name.clone()) == "LC_ALL")
        && asked.any(|name| is_locale_name(&fold_name(name.clone())))
}

pub(super) fn run(
    req: &Request<'_>,
    configured: &BTreeMap<String, String>,
    share: &dyn Share,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<_, _> = share.lease_env().iter().cloned().collect();
    env.extend(configured.clone());
    env.insert(
        fastgate_base::env::RUN_DIR_ENV.into(),
        req.scratch.staging().to_string_lossy().into_owned(),
    );
    env
}

/// Everything a target that keeps fastgate's own environment sees: fastgate's variables under the
/// configured ones, without the fixed `LC_ALL` that the target's `own` locale replaces. `None` when
/// a variable is not UTF-8, because such a value cannot be keyed.
pub(super) fn kept(
    configured: BTreeMap<String, String>,
    own: &BTreeMap<String, String>,
    pass_env: &[String],
) -> Option<BTreeMap<String, String>> {
    let drop_lc_all = drops_fixed_locale(own, pass_env);
    let mut env = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        let name = fold_name(name.into_string().ok()?);
        if drop_lc_all && name == "LC_ALL" {
            continue;
        }
        env.insert(name, value.into_string().ok()?);
    }
    env.extend(
        configured
            .into_iter()
            .map(|(name, value)| (fold_name(name), value)),
    );
    Some(env)
}

/// The environment of a command target whose verdict may be reused: `configured` over the host's
/// carried variables, the `pass-env` ones and those every registered language adds.
pub(super) fn isolate(
    config: &Config,
    languages: &Languages<'_>,
    cwd: &Path,
    own: &BTreeMap<String, String>,
    configured: BTreeMap<String, String>,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    let carried = fastgate_base::env::carried_names();
    let carries = |name: &str| carried.iter().any(|&kept| fold_name(kept.into()) == name);
    workload(config, languages, cwd, own, configured, carries)
}

/// The environment a workload sees in strict mode (`[cache] env-mode = "strict"`), and a target is
/// keyed by: the built-in tool list instead of the carried variables. Everything else is absent
/// from the test and its pass key.
pub(super) fn strict(
    config: &Config,
    languages: &Languages<'_>,
    cwd: &Path,
    own: &BTreeMap<String, String>,
    configured: BTreeMap<String, String>,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    let tool = fastgate_base::env::is_strict_tool_name;
    workload(config, languages, cwd, own, configured, tool)
}

/// `configured` over fastgate's own variables that `keeps`, `pass-env` or a language names, with a
/// `PATH` stripped of private folders. `own` is the workload's own `env`, which `configured` holds.
fn workload(
    config: &Config,
    languages: &Languages<'_>,
    cwd: &Path,
    own: &BTreeMap<String, String>,
    configured: BTreeMap<String, String>,
    keeps: impl Fn(&str) -> bool,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    let pass_env = &config.pass_env;
    let drop_lc_all =
        drops_fixed_locale(own, pass_env) || hides_locale(&configured, pass_env, pass_env.iter());
    let named: BTreeSet<String> = languages
        .inherited_env()
        .map(str::to_owned)
        .chain(pass_env.iter().cloned())
        .map(fold_name)
        .collect();
    let mut env = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        let Ok(name) = name.into_string().map(fold_name) else {
            continue;
        };
        if (drop_lc_all && name == "LC_ALL") || !(named.contains(&name) || keeps(&name)) {
            continue;
        }
        let value = value.into_string().map_err(|_| {
            Diagnostic::error(&code::CANNOT_START, format!("{name} is not valid UTF-8"))
        })?;
        env.insert(name, value);
    }
    env.extend(
        configured
            .into_iter()
            .map(|(name, value)| (fold_name(name), value)),
    );
    let search = env
        .get("PATH")
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"))
        .or_else(fastgate_base::env::default_path)
        .ok_or_else(|| Diagnostic::error(&code::CANNOT_START, "PATH is not set"))?;
    env.insert("PATH".into(), public_path(cwd, &search)?);
    Ok(env)
}

/// Gives `launcher` what every workload of the run starts with. `own` is the workload's own `env`,
/// and `isolated` says whether its environment stands alone instead of over fastgate's.
pub(super) fn equipped(
    launcher: Launcher,
    req: &Request<'_>,
    share: &dyn Share,
    redactor: Redactor,
    own: &BTreeMap<String, String>,
    isolated: bool,
) -> Launcher {
    let removed = drops_fixed_locale(own, &req.config.pass_env).then_some("LC_ALL");
    launcher
        .with_unexported_env(req.languages.unexported_env())
        .with_removed_env(removed.into_iter().collect())
        .with_isolated_environment(isolated)
        .with_redactor(redactor)
        .with_work_check(share.work_check())
        .with_unit_evidence(share.unit())
}

fn public_path(cwd: &Path, search: &OsStr) -> fastgate_diag::Result<String> {
    let entries: Vec<_> = std::env::split_paths(search)
        .filter(|path| !fastgate_base::forbidden(&cwd.join(path)))
        .collect();
    let bad = |why| Diagnostic::error(&code::CANNOT_START, why).boxed();
    if entries.is_empty() {
        return Err(bad(
            "PATH has no usable entries after removing private paths",
        ));
    }
    std::env::join_paths(entries)
        .map_err(|_| bad("the workload PATH cannot be represented"))?
        .into_string()
        .map_err(|_| bad("the workload PATH is not valid UTF-8"))
}
