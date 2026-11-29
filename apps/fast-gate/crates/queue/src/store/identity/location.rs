use super::super::{check_dir, io, local};
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Isolate a test queue beneath its supplied runtime folder.
pub const PRIVATE_QUEUE_ENV: &str = "FASTGATE_PRIVATE_QUEUE";

pub(in crate::store) fn queue_path() -> Result<PathBuf> {
    let runtime = runtime_path(
        private_queue(),
        std::env::var_os("XDG_RUNTIME_DIR"),
        account_runtime(),
    )?;
    check_dir(&runtime).map_err(|d| unavailable(&format!("XDG_RUNTIME_DIR: {}", d.cause)))?;
    local(&runtime)?;
    let base = runtime.join("fastgate");
    match base.symlink_metadata() {
        Ok(_) => check_dir(&base)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(&base, "read", &e)),
    }
    Ok(base.join("queue"))
}

/// Use the login manager's one directory for this UID, even from a cleared environment.
pub(crate) fn account_runtime() -> PathBuf {
    Path::new("/run/user").join(rustix::process::geteuid().as_raw().to_string())
}

fn runtime_path(
    private: bool,
    specified: Option<std::ffi::OsString>,
    account: PathBuf,
) -> Result<PathBuf> {
    let named = specified.map(PathBuf::from);
    if private {
        return named
            .filter(|path| path.is_absolute())
            .ok_or_else(|| unavailable("XDG_RUNTIME_DIR must be absolute for a private queue"));
    }
    if named.as_ref().is_some_and(|path| path != &account) {
        return Err(unavailable(&format!(
            "XDG_RUNTIME_DIR must name the account's runtime {}",
            account.display()
        )));
    }
    Ok(account)
}

fn private_queue() -> bool {
    cfg!(feature = "test-queue") && std::env::var_os(PRIVATE_QUEUE_ENV).is_some_and(|v| v == "1")
}

/// The account's fast-gate home supplies queue policy. A private test uses its fixture.
pub fn reserve_home(fixture: &Path) -> Result<PathBuf> {
    if private_queue() {
        return Ok(fixture.to_path_buf());
    }
    Ok(account_home()?.join(fast_gate_home::DEFAULT_DIR))
}

fn account_home() -> Result<PathBuf> {
    let uid = rustix::process::geteuid().as_raw();
    crate::bounded_io::with_deadline(move || {
        let output = std::process::Command::new("/usr/bin/getent")
            .args(["passwd", &uid.to_string()])
            .output()?;
        let home = output.stdout.split(|&b| b == b':').nth(5);
        let home = home.map(|bytes| Path::new(std::ffi::OsStr::from_bytes(bytes)));
        match home {
            Some(path) if output.status.success() && path.is_absolute() => path.canonicalize(),
            _ => Err(std::io::Error::other(
                "the account has no absolute home directory",
            )),
        }
    })
    .map_err(|e| unavailable(&format!("the password-database home for UID {uid}: {e}")))
}

fn unavailable(cause: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(&code::QUEUE_LOCATION, cause.to_owned()))
}

/// The kernel boot ID is constant for the process lifetime.
pub(crate) fn boot_id() -> Result<&'static str> {
    const FILE: &str = "/proc/sys/kernel/random/boot_id";
    static ID: OnceLock<std::io::Result<String>> = OnceLock::new();
    let path = Path::new(FILE);
    ID.get_or_init(|| {
        let id = crate::bounded_io::text(path)?.trim().to_owned();
        if id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            Ok(id)
        } else {
            Err(std::io::Error::other("invalid kernel boot ID"))
        }
    })
    .as_deref()
    .map_err(|e| io(path, "read", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_account_runtime_cannot_be_redirected() {
        let canonical = PathBuf::from("/run/user/123");
        assert_eq!(
            runtime_path(false, None, canonical.clone()).expect("account runtime"),
            canonical
        );
        assert_eq!(
            runtime_path(
                false,
                Some(canonical.clone().into_os_string()),
                canonical.clone()
            )
            .expect("login runtime"),
            canonical
        );
        for other in ["relative", "/tmp/other-login", ""] {
            let fault = runtime_path(false, Some(other.into()), canonical.clone())
                .expect_err("no other live ledger");
            assert!(fault.cause.contains("XDG_RUNTIME_DIR"));
        }
    }
}
