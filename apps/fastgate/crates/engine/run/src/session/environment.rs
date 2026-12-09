//! Workload inputs shared by the cache lookup and the launcher.

use super::{Request, Share};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::collections::{BTreeMap, BTreeSet};
use std::{ffi::OsStr, path::Path};

/// The variables an isolated environment keeps from fastgate's own, beside those every
/// registered language adds.
const INHERITED: &[&str] = &[
    "JAVA_HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    #[cfg(windows)]
    "SYSTEMROOT",
];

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

/// The environment of a target whose verdict may be reused: the configured variables over the
/// inherited ones, read in name order, and a `PATH` with no private folder.
pub(super) fn isolate<'a>(
    cwd: &Path,
    configured: BTreeMap<String, String>,
    languages: impl Iterator<Item = &'a str>,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    let inherited: BTreeSet<&str> = INHERITED.iter().copied().chain(languages).collect();
    let mut env = BTreeMap::new();
    for name in inherited {
        if let Some(value) = std::env::var_os(name) {
            let value = value.into_string().map_err(|_| {
                Diagnostic::error(&code::CANNOT_START, format!("{name} is not valid UTF-8"))
            })?;
            env.insert(name.to_owned(), value);
        }
    }
    env.extend(configured.into_iter().map(|(name, value)| {
        let name = if cfg!(windows) {
            name.to_ascii_uppercase()
        } else {
            name
        };
        (name, value)
    }));
    let search = env
        .get("PATH")
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("PATH"))
        .or_else(default_path)
        .ok_or_else(|| Diagnostic::error(&code::CANNOT_START, "PATH is not set"))?;
    env.insert("PATH".into(), public_path(cwd, &search)?);
    Ok(env)
}

fn default_path() -> Option<std::ffi::OsString> {
    cfg!(unix).then(|| "/usr/local/bin:/usr/bin:/bin".into())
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
