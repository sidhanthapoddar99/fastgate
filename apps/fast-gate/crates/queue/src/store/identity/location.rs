use super::super::{check_dir, io, local};
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
#[cfg(not(feature = "test-queue"))]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Isolate a test queue beneath its supplied runtime folder.
pub const PRIVATE_QUEUE_ENV: &str = "FASTGATE_PRIVATE_QUEUE";

pub(in crate::store) fn queue_path() -> Result<PathBuf> {
    choose_path(private_runtime(), account_home)
}

pub(in crate::store) fn private_runtime() -> Option<std::ffi::OsString> {
    fixture_runtime(cfg!(feature = "test-queue"), |name| std::env::var_os(name))
}

fn fixture_runtime(
    enabled: bool,
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<std::ffi::OsString> {
    if !enabled {
        return None;
    }
    let selected = env(PRIVATE_QUEUE_ENV)?;
    if selected == "1" {
        Some(env("XDG_RUNTIME_DIR").unwrap_or_default())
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

#[cfg(feature = "test-queue")]
fn account_home() -> Result<PathBuf> {
    Err(unavailable(
        "a test build must set FASTGATE_PRIVATE_QUEUE to select a private queue runtime",
    ))
}

#[cfg(not(feature = "test-queue"))]
fn account_home() -> Result<PathBuf> {
    let uid = rustix::process::geteuid().as_raw();
    crate::bounded_io::with_deadline(move || {
        let output = fast_gate_process::process::reaper::output(
            std::process::Command::new("/usr/bin/getent").args(["passwd", &uid.to_string()]),
        )?;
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
pub fn boot_id() -> Result<&'static str> {
    const FILE: &str = "/proc/sys/kernel/random/boot_id";
    static ID: OnceLock<String> = OnceLock::new();
    let path = Path::new(FILE);
    cached_boot_id(&ID, || {
        let id = crate::bounded_io::text(path)?.trim().to_owned();
        if id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            Ok(id)
        } else {
            Err(std::io::Error::other("invalid kernel boot ID"))
        }
    })
    .map_err(|e| io(path, "read", &e))
}

fn cached_boot_id(
    cache: &OnceLock<String>,
    read: impl FnOnce() -> std::io::Result<String>,
) -> std::io::Result<&str> {
    if let Some(id) = cache.get() {
        return Ok(id);
    }
    // Optional observers use shorter read deadlines than admission. Share the
    // stable value only, so a timed-out observer cannot poison a later read.
    let id = read()?;
    Ok(cache.get_or_init(|| id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_timed_out_boot_id_read_leaves_the_cache_available() {
        let cache = OnceLock::new();
        let timeout = || Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
        assert_eq!(
            cached_boot_id(&cache, timeout).unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
        assert_eq!(
            cached_boot_id(&cache, || Ok("boot".into())).unwrap(),
            "boot"
        );
        assert_eq!(cached_boot_id(&cache, timeout).unwrap(), "boot");
    }

    #[test]
    fn a_test_build_without_a_private_queue_refuses_the_account_home() {
        let runtime = fixture_runtime(true, |_| None);
        let error = choose_path(runtime, account_home).expect_err("the account home is fenced");
        assert_eq!(error.code.id, code::QUEUE_LOCATION.id);
        assert!(error.cause.contains(PRIVATE_QUEUE_ENV), "{error:?}");
    }

    #[test]
    fn production_location_ignores_test_switches_and_alternate_homes() {
        let account = tempfile::tempdir().expect("password database home");
        let home = tempfile::tempdir().expect("selected fast-gate home");
        let runtime = tempfile::tempdir().expect("fixture runtime");
        let expected = account.path().join(".fastgate-queue");
        for switch in ["1".into(), runtime.path().as_os_str().to_owned()] {
            let variables = |name: &str| match name {
                PRIVATE_QUEUE_ENV => Some(switch.clone()),
                "HOME" | "FASTGATE_HOME" => Some(home.path().as_os_str().to_owned()),
                "XDG_RUNTIME_DIR" => Some(runtime.path().as_os_str().to_owned()),
                _ => None,
            };
            let production = fixture_runtime(false, variables);
            assert_eq!(
                choose_path(production, || Ok(account.path().to_path_buf())).unwrap(),
                expected
            );
            let fixture = fixture_runtime(true, variables);
            assert_eq!(
                choose_path(fixture, || unreachable!("the test fixture has a runtime")).unwrap(),
                runtime.path().join("fastgate/queue")
            );
        }
        assert!(
            !expected.exists(),
            "resolving the path leaves the real ledger untouched"
        );
    }
}
