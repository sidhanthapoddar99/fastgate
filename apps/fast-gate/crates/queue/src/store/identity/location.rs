use super::super::{check_dir, io, local};
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Isolate a test queue beneath its supplied runtime folder.
pub const PRIVATE_QUEUE_ENV: &str = "FASTGATE_PRIVATE_QUEUE";

pub(in crate::store) fn queue_path() -> Result<PathBuf> {
    choose_path(private_runtime(), account_home)
}

/// A private queue can use the login runtime, or name its fixture runtime directly so a systemd
/// client can keep using the real login bus.
pub(in crate::store) fn private_runtime() -> Option<std::ffi::OsString> {
    let selected = std::env::var_os(PRIVATE_QUEUE_ENV)?;
    if selected == "1" {
        Some(std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_default())
    } else {
        Path::new(&selected).is_absolute().then_some(selected)
    }
}

fn choose_path(
    runtime: Option<std::ffi::OsString>,
    account_home: impl FnOnce() -> Result<PathBuf>,
) -> Result<PathBuf> {
    let Some(runtime) = runtime else {
        let home = account_home()?;
        check_dir(&home)?;
        local(&home)?;
        return Ok(home.join(".fastgate-queue"));
    };
    let runtime = PathBuf::from(runtime);
    if !runtime.is_absolute() {
        return Err(unavailable("a private queue's runtime must be absolute"));
    }
    check_dir(&runtime).map_err(|d| unavailable(&format!("private runtime: {}", d.cause)))?;
    let base = runtime.join("fastgate");
    match base.symlink_metadata() {
        Ok(_) => check_dir(&base)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(&base, "read", &e)),
    }
    Ok(base.join("queue"))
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
    fn production_queue_uses_the_account_home_without_a_login_runtime() {
        let home = tempfile::tempdir().expect("account home");
        let expected = home.path().join(".fastgate-queue");
        let path = choose_path(None, || Ok(home.path().to_path_buf()));
        assert_eq!(path.expect("canonical queue path"), expected);
        assert!(!expected.exists(), "path resolution is read-only");
    }
}
