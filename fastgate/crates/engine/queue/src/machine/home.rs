//! The account's own home, where the queue lives: from the password database on Unix, never from
//! `HOME`, so every process of the account finds the same queue whatever its environment says.
//! On Windows it is the account's local application data folder.

use std::path::PathBuf;

/// The account's home, or why it could not be found.
#[cfg(target_os = "linux")]
pub(crate) fn account_home() -> Result<PathBuf, String> {
    use fastgate_base::started::asking;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    let uid = rustix::process::geteuid().as_raw();
    fastgate_base::bounded_io::with_deadline(move || {
        let mut getent = std::process::Command::new("/usr/bin/getent");
        getent.args(["passwd", &uid.to_string()]);
        let output = asking(|| fastgate_base::launch::output(&mut getent))?;
        let home = output.stdout.split(|&b| b == b':').nth(5);
        let home = home.map(|bytes| Path::new(std::ffi::OsStr::from_bytes(bytes)));
        match home {
            Some(path) if output.status.success() && path.is_absolute() => path.canonicalize(),
            _ => Err(std::io::Error::other(
                "the account has no absolute home directory",
            )),
        }
    })
    .map_err(|e| format!("the password-database home for UID {uid}: {e}"))
}

/// The account's home, or why it could not be found.
#[cfg(target_os = "macos")]
pub(crate) fn account_home() -> Result<PathBuf, String> {
    let uid = nix::unistd::Uid::effective();
    let user = nix::unistd::User::from_uid(uid)
        .map_err(|e| format!("the password-database home for UID {uid}: {e}"))?
        .ok_or_else(|| format!("the password database has no account for UID {uid}"))?;
    if !user.dir.is_absolute() {
        return Err(format!(
            "the account of UID {uid} has no absolute home directory"
        ));
    }
    user.dir
        .canonicalize()
        .map_err(|e| format!("the password-database home for UID {uid}: {e}"))
}

/// The account's local application data folder, as the shell names it. It is not canonicalized,
/// because that gives the `\\?\` form, which other tools and path comparisons do not expect.
#[cfg(windows)]
pub(crate) fn account_home() -> Result<PathBuf, String> {
    match dirs_sys::known_folder_local_app_data() {
        Some(path) if path.is_absolute() => Ok(path),
        _ => Err("the account has no absolute local application data folder".to_owned()),
    }
}
