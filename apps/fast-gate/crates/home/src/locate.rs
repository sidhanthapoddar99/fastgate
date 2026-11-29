//! Where the home is: `$FASTGATE_HOME`, else `$HOME/.fastgate`. This is the one copy of that rule;
//! every crate that needs a path in the home asks here.

use fast_gate_diag::{Diagnostic, codes::home as code};
use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The variable that moves the home.
pub const HOME_ENV: &str = "FASTGATE_HOME";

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
    /// `$HOME/.fastgate`, because `FASTGATE_HOME` is unset or empty.
    Default,
}

/// The home's path and what chose it. Nothing on disk is read or created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Located {
    pub path: PathBuf,
    pub source: Source,
}

/// The home for this process's environment and working folder. The user's home folder comes from
/// `std::env::home_dir`, which reads `HOME` and falls back to the system's user record, so a
/// process with no `HOME` still finds it.
pub fn locate() -> fast_gate_diag::Result<Located> {
    let cwd = std::env::current_dir().ok();
    locate_from(
        std::env::var_os(HOME_ENV),
        std::env::home_dir().map(PathBuf::into_os_string),
        cwd.as_deref(),
    )
}

/// The home for these values of `FASTGATE_HOME` and `HOME`, and the folder fast-gate started in.
/// A relative `FASTGATE_HOME` is made absolute once, against `cwd`, so the rest of the run uses one
/// path. An empty one is an error, because it is most often a variable that was meant to be set.
pub fn locate_from(
    fastgate_home: Option<OsString>,
    home: Option<OsString>,
    cwd: Option<&Path>,
) -> fast_gate_diag::Result<Located> {
    if let Some(value) = fastgate_home {
        if value.is_empty() {
            return Err(Box::new(Diagnostic::error(
                &code::EMPTY_HOME,
                "FASTGATE_HOME is set but empty",
            )));
        }
        let path = PathBuf::from(&value);
        let path = match (path.is_absolute(), cwd) {
            (true, _) => path,
            (false, Some(cwd)) if cwd.is_absolute() => cwd.join(path),
            (false, _) => {
                return Err(Box::new(Diagnostic::error(
                    &code::NO_HOME,
                    format!(
                        "FASTGATE_HOME is `{}`, a relative path, and the current folder is unknown",
                        path.display()
                    ),
                )));
            }
        };
        return Ok(Located {
            path,
            source: Source::Variable,
        });
    }
    match home.filter(|v| !v.is_empty()).map(PathBuf::from) {
        Some(home) if home.is_absolute() => Ok(Located {
            path: home.join(DEFAULT_DIR),
            source: Source::Default,
        }),
        Some(home) => Err(Box::new(Diagnostic::error(
            &code::NO_HOME,
            format!(
                "FASTGATE_HOME is unset and HOME is `{}`, a relative path",
                home.display()
            ),
        ))),
        None => Err(Box::new(Diagnostic::error(
            &code::NO_HOME,
            "FASTGATE_HOME and HOME are both unset",
        ))),
    }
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

    fn cwd() -> Option<&'static Path> {
        Some(Path::new("/work"))
    }

    #[test]
    fn the_variable_wins() {
        let l = locate_from(os("/srv/fg"), os("/home/a"), cwd()).expect("located");
        assert_eq!(l.path, PathBuf::from("/srv/fg"));
        assert_eq!(l.source, Source::Variable);
    }

    #[test]
    fn unset_falls_back_to_home() {
        let l = locate_from(None, os("/home/a"), cwd()).expect("located");
        assert_eq!(l.path, PathBuf::from("/home/a/.fastgate"));
        assert_eq!(l.source, Source::Default);
    }

    #[test]
    fn an_empty_variable_is_an_error() {
        let d = locate_from(os(""), os("/home/a"), cwd()).expect_err("empty");
        assert_eq!(d.code.id, code::EMPTY_HOME.id);
    }

    #[test]
    fn a_relative_variable_is_made_absolute_against_the_start_folder() {
        let l = locate_from(os("rel/fg"), os("/home/a"), cwd()).expect("located");
        assert_eq!(l.path, PathBuf::from("/work/rel/fg"));
        let d = locate_from(os("rel/fg"), os("/home/a"), None).expect_err("no cwd");
        assert_eq!(d.code.id, code::NO_HOME.id);
    }

    #[test]
    fn no_usable_home_is_an_error() {
        for home in [None, os(""), os("relative")] {
            let d = locate_from(None, home, cwd()).expect_err("no home");
            assert_eq!(d.code.id, code::NO_HOME.id);
        }
    }
}
