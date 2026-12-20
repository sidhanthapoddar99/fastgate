//! Where the home is: `$FASTGATE_HOME`, else `$HOME/.fastgate`. This is the one copy of that rule;
//! every crate that needs a path in the home asks here.

use fastgate_diag::{Diagnostic, codes::home as code};
use serde::Serialize;
use std::ffi::OsString;
use std::path::PathBuf;

/// The home's folder name under `$HOME` when `FASTGATE_HOME` is unset.
pub const DEFAULT_DIR: &str = ".fastgate";

/// The default as help prints it. A test ties it to [`DEFAULT_DIR`].
pub const DEFAULT_TEXT: &str = "$HOME/.fastgate";

/// What chose the home's path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Source {
    /// `FASTGATE_HOME` named it.
    Variable,
    /// `$HOME/.fastgate`, because `FASTGATE_HOME` is unset.
    Default,
}

/// The home's path and what chose it. Nothing on disk is read or created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Located {
    pub path: PathBuf,
    pub source: Source,
}

/// The home for this process's environment. The user's home folder comes from
/// `std::env::home_dir`, which reads `HOME` and falls back to the system's user record, so a
/// process with no `HOME` still finds it. A test build refuses the account's own home.
pub fn locate() -> fastgate_diag::Result<Located> {
    let located = locate_from(
        std::env::var_os(fastgate_base::env::HOME_ENV),
        account_home().map(PathBuf::into_os_string),
    )?;
    #[cfg(any(test, feature = "test-home"))]
    crate::account::refused(&located.path)?;
    Ok(located)
}

/// The account's own home folder: `HOME`, else the system's user record, and the profile folder
/// on Windows.
pub fn user_home() -> Option<PathBuf> {
    account_home()
}

#[cfg(unix)]
fn account_home() -> Option<PathBuf> {
    std::env::home_dir()
}

#[cfg(windows)]
fn account_home() -> Option<PathBuf> {
    dirs_sys::known_folder_profile()
}

/// Where the account keeps what it downloads, best first: the XDG download folder that
/// `user-dirs.dirs` names, then `~/Downloads`, on Linux and the BSDs.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn downloads() -> Vec<PathBuf> {
    let named = dirs_sys::user_dir("DOWNLOAD");
    named.into_iter().chain(in_home("Downloads")).collect()
}

/// `~/Downloads`, which macOS makes for every account.
#[cfg(target_os = "macos")]
pub fn downloads() -> Vec<PathBuf> {
    in_home("Downloads").into_iter().collect()
}

/// The Downloads known folder, which a person may have moved.
#[cfg(windows)]
pub fn downloads() -> Vec<PathBuf> {
    dirs_sys::known_folder_downloads().into_iter().collect()
}

#[cfg(unix)]
fn in_home(name: &str) -> Option<PathBuf> {
    account_home().map(|home| home.join(name))
}

/// The home for these values of `FASTGATE_HOME` and `HOME`. `FASTGATE_HOME` must be an absolute
/// path: an empty one is most often a variable a script meant to fill, a relative one would give
/// each start folder its own home and split the shared state, and one starting with `~` was not
/// expanded by any shell.
pub fn locate_from(
    fastgate_home: Option<OsString>,
    home: Option<OsString>,
) -> fastgate_diag::Result<Located> {
    if let Some(value) = fastgate_home {
        return variable(value).map(|path| Located {
            path,
            source: Source::Variable,
        });
    }
    match home.filter(|v| !v.is_empty()).map(PathBuf::from) {
        Some(home) if home.is_absolute() => Ok(Located {
            path: home.join(DEFAULT_DIR),
            source: Source::Default,
        }),
        Some(home) => Err(Diagnostic::error(
            &code::NO_HOME,
            format!(
                "FASTGATE_HOME is unset and HOME is `{}`, a relative path",
                home.display()
            ),
        )
        .boxed()),
        None => Err(Diagnostic::error(
            &code::NO_HOME,
            "FASTGATE_HOME is unset and no home folder is known for this user",
        )
        .boxed()),
    }
}

fn variable(value: OsString) -> fastgate_diag::Result<PathBuf> {
    if value.is_empty() {
        return Err(Diagnostic::error(&code::EMPTY_HOME, "FASTGATE_HOME is set but empty").boxed());
    }
    let path = PathBuf::from(&value);
    let cause = if value.to_string_lossy().starts_with('~') {
        format!(
            "FASTGATE_HOME is `{}`: it starts with `~`, which no shell expanded",
            path.display()
        )
    } else if !path.is_absolute() {
        format!("FASTGATE_HOME is `{}`, a relative path", path.display())
    } else {
        return Ok(path);
    };
    Err(Diagnostic::error(&code::RELATIVE_HOME, cause).boxed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_text_names_the_default_folder() {
        assert_eq!(DEFAULT_TEXT, format!("$HOME/{DEFAULT_DIR}"));
    }

    fn os(s: &str) -> Option<OsString> {
        Some(OsString::from(s))
    }

    /// `path` as an absolute path here: Windows needs a drive before the root.
    fn absolute(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{path}")
        } else {
            path.to_owned()
        }
    }

    #[test]
    fn the_variable_wins() {
        let l = locate_from(os(&absolute("/srv/fg")), os(&absolute("/home/a"))).expect("located");
        assert_eq!(l.path, PathBuf::from(absolute("/srv/fg")));
        assert_eq!(l.source, Source::Variable);
    }

    #[test]
    fn unset_falls_back_to_home() {
        let l = locate_from(None, os(&absolute("/home/a"))).expect("located");
        assert_eq!(l.path, PathBuf::from(absolute("/home/a/.fastgate")));
        assert_eq!(l.source, Source::Default);
    }

    #[test]
    fn an_empty_variable_is_an_error() {
        let d = locate_from(os(""), os("/home/a")).expect_err("empty");
        assert_eq!(d.code.id, code::EMPTY_HOME.id);
    }

    #[test]
    fn a_relative_or_tilde_variable_is_an_error() {
        for value in ["rel/fg", "./fg", "~/fg", "~"] {
            let d = locate_from(os(value), os("/home/a")).expect_err(value);
            assert_eq!(d.code.id, code::RELATIVE_HOME.id, "{value}");
        }
        let d = locate_from(os("~/fg"), os("/home/a")).expect_err("tilde");
        assert!(d.cause.contains("no shell expanded"), "{}", d.cause);
    }

    #[test]
    fn no_usable_home_is_an_error() {
        for home in [None, os(""), os("relative")] {
            let d = locate_from(None, home).expect_err("no home");
            assert_eq!(d.code.id, code::NO_HOME.id);
        }
    }
}
