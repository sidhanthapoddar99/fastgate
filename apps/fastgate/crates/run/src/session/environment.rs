//! Workload inputs shared by the cache lookup and the launcher.

use super::{Request, Share};
use fastgate_diag::{Diagnostic, codes::run as code};
use std::{collections::BTreeMap, ffi::OsStr, path::Path};

pub(super) fn run(
    req: &Request<'_>,
    cwd: &Path,
    configured: &BTreeMap<String, String>,
    share: &dyn Share,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    let mut env: BTreeMap<_, _> = share.lease_env().iter().cloned().collect();
    env.extend(configured.clone());
    if req.cache {
        let search = env
            .get("PATH")
            .map(std::ffi::OsString::from)
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
        env.insert("PATH".into(), public_path(cwd, &search)?);
    }
    env.insert(
        "FASTGATE_RUN_DIR".into(),
        req.scratch.staging().to_string_lossy().into_owned(),
    );
    Ok(env)
}

fn public_path(cwd: &Path, search: &OsStr) -> fastgate_diag::Result<String> {
    let entries: Vec<_> = std::env::split_paths(search)
        .filter(|path| !fastgate_exec::forbidden(&cwd.join(path)))
        .collect();
    let bad = |why| Box::new(Diagnostic::error(&code::CANNOT_START, why));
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
