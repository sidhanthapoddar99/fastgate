//! Workload inputs shared by the cache lookup and the launcher.

use super::{Request, Share};
use fastgate_base::env::{fixed_locale, fold_name, is_locale_name};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::collections::{BTreeMap, BTreeSet};
use std::{ffi::OsStr, path::Path};

/// Whether fastgate's fixed `LC_ALL` must be dropped for a workload because its own `env` sets
/// another locale variable (`LANG`, `LANGUAGE`, or `LC_*`) without setting `LC_ALL` and
/// `[cache] pass-env` does not list `LC_ALL`.
pub(super) fn drops_fixed_locale(
    configured: &BTreeMap<String, String>,
    pass_env: &[String],
) -> bool {
    if fixed_locale().is_none() {
        return false;
    }
    let sets_lc_all = configured
        .keys()
        .any(|name| fold_name(name.clone()) == "LC_ALL");
    let passes_lc_all = pass_env
        .iter()
        .any(|name| fold_name(name.clone()) == "LC_ALL");
    !sets_lc_all
        && !passes_lc_all
        && configured
            .keys()
            .any(|name| is_locale_name(&fold_name(name.clone())))
}

/// Inherited variables a non-isolated launcher removes for a workload whose own `env` is `own`.
pub(super) fn dropped_locale_vars(
    own: &BTreeMap<String, String>,
    pass_env: &[String],
) -> Vec<&'static str> {
    if drops_fixed_locale(own, pass_env) {
        vec!["LC_ALL"]
    } else {
        Vec::new()
    }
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
/// configured ones. `None` when a variable is not UTF-8, because such a value cannot be keyed.
pub(super) fn inherited(
    configured: BTreeMap<String, String>,
    drop_lc_all: bool,
) -> Option<BTreeMap<String, String>> {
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

/// Whether `pass_env` passes a non-`LC_ALL` locale variable without passing `LC_ALL` (and without
/// `configured` setting `LC_ALL`), so fastgate's fixed `LC_ALL` must be dropped.
fn pass_drops_fixed_locale(configured: &BTreeMap<String, String>, pass_env: &[String]) -> bool {
    if fixed_locale().is_none() {
        return false;
    }
    let configured_lc_all = configured
        .keys()
        .any(|name| fold_name(name.clone()) == "LC_ALL");
    let passed_lc_all = pass_env
        .iter()
        .any(|name| fold_name(name.clone()) == "LC_ALL");
    !configured_lc_all
        && !passed_lc_all
        && pass_env
            .iter()
            .any(|name| is_locale_name(&fold_name(name.clone())))
}

/// The environment of a target whose verdict may be reused: the configured variables over the
/// host's carried ones, declared `pass-env` names, and those every registered language adds, read
/// in name order, and a `PATH` with no private folder.
pub(super) fn isolate<'a>(
    cwd: &Path,
    configured: BTreeMap<String, String>,
    pass_env: &[String],
    languages: impl Iterator<Item = &'a str>,
    drop_lc_all: bool,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    let drop_lc_all = drop_lc_all || pass_drops_fixed_locale(&configured, pass_env);
    let inherited: BTreeSet<String> = fastgate_base::env::carried_names()
        .iter()
        .copied()
        .chain(languages)
        .map(|name| fold_name(name.to_owned()))
        .chain(pass_env.iter().map(|name| fold_name(name.clone())))
        .filter(|name| !(drop_lc_all && name == "LC_ALL"))
        .collect();
    let mut env = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let folded = fold_name(name_str.to_owned());
        if inherited.contains(&folded) {
            let value = value.into_string().map_err(|_| {
                Diagnostic::error(&code::CANNOT_START, format!("{folded} is not valid UTF-8"))
            })?;
            env.insert(folded, value);
        }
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

/// The environment a target sees in strict mode: the built-in tool list, language-carried
/// variables, declared `pass-env` variables, and `configured` (lease and target `env`), with a
/// `PATH` stripped of private folders. Everything else is absent from the test and its pass key.
pub(super) fn strict<'a>(
    cwd: &Path,
    configured: BTreeMap<String, String>,
    pass_env: &[String],
    languages: impl Iterator<Item = &'a str>,
    drop_lc_all: bool,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    let drop_lc_all = drop_lc_all || pass_drops_fixed_locale(&configured, pass_env);
    let language_names: BTreeSet<&str> = languages.collect();
    let passed: BTreeSet<String> = pass_env
        .iter()
        .map(|name| fold_name(name.clone()))
        .collect();
    let mut env = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let folded = fold_name(name_str.to_owned());
        if drop_lc_all && folded == "LC_ALL" {
            continue;
        }
        if fastgate_base::env::is_strict_tool_name(&folded)
            || language_names.contains(folded.as_str())
            || passed.contains(&folded)
        {
            let value = value.into_string().map_err(|_| {
                Diagnostic::error(&code::CANNOT_START, format!("{folded} is not valid UTF-8"))
            })?;
            env.insert(folded, value);
        }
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
