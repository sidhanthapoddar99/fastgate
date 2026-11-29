//! Choose the single verified runtime directory used by production queue clients.
use super::super::{check_dir, make_dir};
use fast_gate_diag::{Diagnostic, codes::queue as code};
use std::path::{Path, PathBuf};

/// Set to `1`, the queue lives under `XDG_RUNTIME_DIR` as given, apart from the user's one queue,
/// on purpose: for a test that must not touch the machine's real queue.
pub const PRIVATE_QUEUE_ENV: &str = "FASTGATE_PRIVATE_QUEUE";

/// `$XDG_RUNTIME_DIR/fastgate/queue`, the user's one queue, with `fastgate/` made. The runtime
/// folder itself must be there and be this user's own, as the login session makes it, and be the
/// user's one runtime folder, so no two processes of one user ever plan in two queues.
pub(in crate::store) fn runtime_queue() -> fast_gate_diag::Result<PathBuf> {
    let set = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let Some(runtime) = set.filter(|d| d.is_absolute()) else {
        return Err(Box::new(Diagnostic::error(
            &code::NO_RUNTIME_DIR,
            "XDG_RUNTIME_DIR is not set to an absolute path".to_owned(),
        )));
    };
    match std::fs::symlink_metadata(&runtime) {
        Ok(_) => {
            check_dir(&runtime).map_err(|_| no_runtime(&runtime, "is not this user's folder"))?
        }
        Err(e) => return Err(no_runtime(&runtime, &e.to_string())),
    }
    if !private_queue() {
        let uid = rustix::process::getuid().as_raw();
        the_users_one(&runtime, &PathBuf::from(format!("/run/user/{uid}")))?;
    }
    let ours = runtime.join("fastgate");
    make_dir(&ours)?;
    Ok(ours.join("queue"))
}

pub(in crate::store) fn private_queue() -> bool {
    std::env::var_os(PRIVATE_QUEUE_ENV).is_some_and(|v| v == "1")
}

/// Checks that `runtime` is the user's one runtime folder: `logind`, the folder the login manager
/// makes for the user. Without a verified common folder the queue cannot be shared safely.
fn the_users_one(runtime: &Path, logind: &Path) -> fast_gate_diag::Result<()> {
    check_dir(logind).map_err(|d| no_runtime(logind, &d.cause))?;
    let same = |p: &Path| std::fs::canonicalize(p).map_err(|e| no_runtime(p, &e.to_string()));
    if same(runtime)? == same(logind)? {
        return Ok(());
    }
    Err(no_runtime(
        runtime,
        &format!(
            "is not this user's runtime folder {}, so a queue there would be apart from the \
             user's one queue; set {PRIVATE_QUEUE_ENV}=1 for a queue apart on purpose",
            logind.display()
        ),
    ))
}

pub(in crate::store) fn no_runtime(dir: &Path, why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::NO_RUNTIME_DIR,
        format!("XDG_RUNTIME_DIR {}: {why}", dir.display()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_users_one_runtime_folder_holds_the_queue() {
        let dir = tempfile::tempdir().expect("temp");
        let (logind, other) = (dir.path().join("logind"), dir.path().join("other"));
        std::fs::create_dir(&logind).expect("folder");
        std::fs::create_dir(&other).expect("folder");
        assert!(the_users_one(&logind, &logind).is_ok());
        let d = the_users_one(&other, &logind).expect_err("a second runtime folder");
        assert_eq!(d.code.id, code::NO_RUNTIME_DIR.id);
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&logind, &link).expect("link");
        assert!(
            the_users_one(&link, &logind).is_ok(),
            "the same folder by another name"
        );
        let none = dir.path().join("no-logind");
        for runtime in [&logind, &other] {
            let d = the_users_one(runtime, &none).expect_err("no common runtime folder");
            assert_eq!(d.code.id, code::NO_RUNTIME_DIR.id);
        }
    }
}
