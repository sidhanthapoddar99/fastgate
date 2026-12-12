//! In a test build, the guard that keeps every test out of the account's own home. A test build is
//! this crate's own tests, or a build with the `test-home` feature, which every crate that reaches
//! this one turns on for its tests. The account's home comes from the system's user record, not
//! from `HOME`, so a test that forgot to name a folder is refused whatever its environment says.

use fastgate_diag::{Diagnostic, codes::home as code};
use std::path::{Path, PathBuf};

/// An error when `home` is the account's own fastgate home or lies in it. It runs before anything
/// is read or made there.
pub(crate) fn refused(home: &Path) -> fastgate_diag::Result<()> {
    let account = account_home().map_err(|why| {
        Diagnostic::error(
            &code::NO_HOME,
            format!("a test build could not tell which home is the account's own: {why}"),
        )
        .boxed()
    })?;
    outside(home, &account.join(crate::DEFAULT_DIR))
}

fn outside(home: &Path, account: &Path) -> fastgate_diag::Result<()> {
    if !home.starts_with(account) && !resolved(home).starts_with(resolved(account)) {
        return Ok(());
    }
    Err(Diagnostic::error(
        &code::NO_HOME,
        format!(
            "a test build never uses the account's own home {}; give the test a folder of its own \
             in FASTGATE_HOME or HOME",
            account.display()
        ),
    )
    .boxed())
}

/// `path` with the links of its longest existing part followed, so another spelling of a folder
/// is still that folder.
fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|there| {
            let real = fastgate_base::path::canonical(there).ok()?;
            Some(match path.strip_prefix(there) {
                Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                _ => real,
            })
        })
        .unwrap_or_else(|| path.to_owned())
}

#[cfg(unix)]
fn account_home() -> Result<PathBuf, String> {
    let uid = nix::unistd::Uid::effective();
    match nix::unistd::User::from_uid(uid) {
        Ok(Some(user)) => Ok(user.dir),
        Ok(None) => Err(format!("the system has no user record for UID {uid}")),
        Err(e) => Err(format!("the user record of UID {uid}: {e}")),
    }
}

#[cfg(windows)]
fn account_home() -> Result<PathBuf, String> {
    dirs_sys::known_folder_profile().ok_or_else(|| "Windows names no profile folder".to_owned())
}

#[cfg(test)]
mod tests;
