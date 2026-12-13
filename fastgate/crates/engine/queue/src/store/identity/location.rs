use super::super::{check_dir, io};
use crate::machine::prove_local;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use std::path::{Path, PathBuf};

pub(in crate::store) fn queue_path() -> Result<PathBuf> {
    known_switch(cfg!(feature = "test-queue"), |name| std::env::var_os(name))?;
    choose_path(private_runtime(), account_home)
}

/// Only a test build has a private queue. Another build that ignored the variable would use the
/// account's queue for what its caller takes for a test, so it refuses.
fn known_switch(enabled: bool, env: impl Fn(&str) -> Option<std::ffi::OsString>) -> Result<()> {
    let name = fastgate_base::env::PRIVATE_QUEUE_ENV;
    if enabled || env(name).is_none() {
        return Ok(());
    }
    Err(unavailable(&format!(
        "{name} is set, and only a test build of fastgate has a private queue. Unset it to use your own queue"
    )))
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
    let selected = env(fastgate_base::env::PRIVATE_QUEUE_ENV)?;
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
        prove_local(&home)?;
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
    crate::machine::account_home().map_err(|cause| unavailable(&cause))
}

fn unavailable(cause: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(&code::QUEUE_LOCATION, cause.to_owned()))
}

/// The kernel boot ID is constant for the process lifetime.
pub fn boot_id() -> Result<&'static str> {
    crate::machine::boot_id().map_err(|(file, e)| io(file, "read", &e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_build_without_a_private_queue_refuses_the_account_home() {
        let runtime = fixture_runtime(true, |_| None);
        let error = choose_path(runtime, account_home).expect_err("the account home is fenced");
        assert_eq!(error.code.id, code::QUEUE_LOCATION.id);
        assert!(
            error.cause.contains(fastgate_base::env::PRIVATE_QUEUE_ENV),
            "{error:?}"
        );
    }

    #[test]
    fn production_location_refuses_the_test_switch_and_ignores_alternate_homes() {
        let account = tempfile::tempdir().expect("password database home");
        let home = tempfile::tempdir().expect("selected fastgate home");
        let runtime = tempfile::tempdir().expect("fixture runtime");
        let expected = account.path().join(".fastgate-queue");
        for switch in ["1".into(), runtime.path().as_os_str().to_owned()] {
            let variables = |name: &str| match name {
                fastgate_base::env::PRIVATE_QUEUE_ENV => Some(switch.clone()),
                "HOME" | fastgate_base::env::HOME_ENV => Some(home.path().as_os_str().to_owned()),
                "XDG_RUNTIME_DIR" => Some(runtime.path().as_os_str().to_owned()),
                _ => None,
            };
            let refused = known_switch(false, variables).expect_err("the switch is not ignored");
            assert_eq!(refused.code.id, code::QUEUE_LOCATION.id);
            known_switch(true, variables).expect("a test build takes it");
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
