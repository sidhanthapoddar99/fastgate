//! Where the home is: `$FASTGATE_HOME`, else `$HOME/.fastgate`. This is the one copy of that rule;
//! every crate that needs a path in the home asks here.

use fast_gate_diag::{Diagnostic, codes::home as code};
use serde::Serialize;
use std::ffi::OsString;
use std::path::PathBuf;

/// The variable that moves the home.
pub const HOME_ENV: &str = "FASTGATE_HOME";

/// The home's folder name under `$HOME` when `FASTGATE_HOME` is unset.
pub const DEFAULT_DIR: &str = ".fastgate";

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

/// The home for this process's environment.
pub fn locate() -> crate::Result<Located> {
    locate_from(std::env::var_os(HOME_ENV), std::env::var_os("HOME"))
}

/// The home for these values of `FASTGATE_HOME` and `HOME`. An empty value counts as unset, as a
/// shell's `FASTGATE_HOME= cmd` means. A relative path is an error, because it would name a
/// different folder from each working folder.
pub fn locate_from(
    fastgate_home: Option<OsString>,
    home: Option<OsString>,
) -> crate::Result<Located> {
    if let Some(value) = fastgate_home.filter(|v| !v.is_empty()) {
        let path = PathBuf::from(&value);
        if !path.is_absolute() {
            return Err(Box::new(Diagnostic::error(
                &code::RELATIVE_HOME,
                format!("FASTGATE_HOME is `{}`, a relative path", path.display()),
            )));
        }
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

    fn os(s: &str) -> Option<OsString> {
        Some(OsString::from(s))
    }

    #[test]
    fn the_variable_wins() {
        let l = locate_from(os("/srv/fg"), os("/home/a")).expect("located");
        assert_eq!(l.path, PathBuf::from("/srv/fg"));
        assert_eq!(l.source, Source::Variable);
    }

    #[test]
    fn unset_or_empty_falls_back_to_home() {
        for var in [None, os("")] {
            let l = locate_from(var, os("/home/a")).expect("located");
            assert_eq!(l.path, PathBuf::from("/home/a/.fastgate"));
            assert_eq!(l.source, Source::Default);
        }
    }

    #[test]
    fn a_relative_variable_is_an_error() {
        let d = locate_from(os("rel/fg"), os("/home/a")).expect_err("relative");
        assert_eq!(d.code.id, code::RELATIVE_HOME.id);
    }

    #[test]
    fn no_usable_home_is_an_error() {
        for home in [None, os(""), os("relative")] {
            let d = locate_from(None, home).expect_err("no home");
            assert_eq!(d.code.id, code::NO_HOME.id);
        }
    }
}
