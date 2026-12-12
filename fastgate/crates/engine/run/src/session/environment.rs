//! Workload inputs shared by the cache lookup and the launcher.

use super::{Request, Share};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::collections::{BTreeMap, BTreeSet};
use std::{ffi::OsStr, path::Path};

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
pub(super) fn inherited(configured: BTreeMap<String, String>) -> Option<BTreeMap<String, String>> {
    let mut env = BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        let name = fastgate_base::env::fold_name(name.into_string().ok()?);
        env.insert(name, value.into_string().ok()?);
    }
    env.extend(
        configured
            .into_iter()
            .map(|(name, value)| (fastgate_base::env::fold_name(name), value)),
    );
    Some(env)
}

/// The environment of a target whose verdict may be reused: the configured variables over the
/// host's carried ones and those every registered language adds, read in name order, and a
/// `PATH` with no private folder.
pub(super) fn isolate<'a>(
    cwd: &Path,
    configured: BTreeMap<String, String>,
    languages: impl Iterator<Item = &'a str>,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    let inherited: BTreeSet<&str> = fastgate_base::env::carried_names()
        .iter()
        .copied()
        .chain(languages)
        .collect();
    let mut env = BTreeMap::new();
    for name in inherited {
        if let Some(value) = std::env::var_os(name) {
            let value = value.into_string().map_err(|_| {
                Diagnostic::error(&code::CANNOT_START, format!("{name} is not valid UTF-8"))
            })?;
            env.insert(name.to_owned(), value);
        }
    }
    env.extend(
        configured
            .into_iter()
            .map(|(name, value)| (fastgate_base::env::fold_name(name), value)),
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
