//! The tools fast-gate runs, and what it knows about each: how its results may be cached, what its
//! exit codes mean, how it prints its version, and which arguments fast-gate keeps for itself.
//!
//! fast-gate never checks code itself: each tool is the project's own, at the version the unit
//! pins, and fast-gate only chooses what to give it, caches what it can prove, and reads the report.

mod args;
mod exits;
mod version;

pub use args::{Argv, refused};
pub use exits::{Exit, meaning};
pub use version::version_in;

use serde::Serialize;

/// One tool fast-gate knows how to run and read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tool {
    /// `ruff check`: Python lint, a JSON report.
    Ruff,
    /// `mypy`: Python types over the whole unit, one JSON object per line.
    Mypy,
    /// `oxlint`: JavaScript and TypeScript lint, a JSON report.
    Oxlint,
    /// `oxfmt`: formatting of every kind it supports; `--check` names each file it would change.
    Oxfmt,
    /// `tsc --noEmit`: TypeScript types over the whole project its `tsconfig.json` names.
    Tsc,
}

/// What a tool is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Report, change nothing. The gate's mode.
    Check,
    /// Apply the tool's safe fixes, or format.
    Fix,
    /// Apply every fix, including those that may change the program's meaning.
    FixUnsafe,
}

/// How a unit's results may be kept, by what fast-gate can prove the tool read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Caching {
    /// A formatter's verdict on a file depends on that file and the config alone, so each file is
    /// kept on its own and only changed files are given to the tool.
    PerFile,
    /// A linter's rules may read other files, such as the modules an import names, so the unit is
    /// kept whole, keyed on every file and config it reads, and any change runs all of it.
    PerUnit,
    /// A type checker resolves modules through package manifests and installed packages that no
    /// listing names, so nothing is kept; the tool's own incremental state makes it quick.
    None,
}

/// Where a tool's files come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discovery {
    /// The tool lists the files it would check: these words, before the paths.
    Lists(&'static [&'static str]),
    /// The tool has no listing; it is given every file git lists under the paths and skips the
    /// kinds it does not read, and its report counts what it checked.
    GivenFiles,
    /// The tool walks the paths itself and has no listing.
    Walks,
    /// The tool reads its own project file and takes no path.
    ProjectFile,
}

impl Tool {
    pub const ALL: [Tool; 5] = [Self::Ruff, Self::Mypy, Self::Oxlint, Self::Oxfmt, Self::Tsc];

    /// The name a unit's `runner` uses.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ruff => "ruff",
            Self::Mypy => "mypy",
            Self::Oxlint => "oxlint",
            Self::Oxfmt => "oxfmt",
            Self::Tsc => "tsc",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    pub const fn caching(self) -> Caching {
        match self {
            Self::Oxfmt => Caching::PerFile,
            Self::Ruff | Self::Oxlint => Caching::PerUnit,
            Self::Mypy | Self::Tsc => Caching::None,
        }
    }

    pub const fn discovery(self) -> Discovery {
        match self {
            Self::Ruff => Discovery::Lists(&["check", "--show-files"]),
            Self::Oxlint => Discovery::Lists(&["--debug=files"]),
            Self::Oxfmt => Discovery::GivenFiles,
            Self::Mypy => Discovery::Walks,
            Self::Tsc => Discovery::ProjectFile,
        }
    }

    /// Whether the tool has anything to do in `mode`: a type checker cannot fix. A caller leaves
    /// such a unit out of the run; one given anyway has not run.
    pub const fn applies(self, mode: Mode) -> bool {
        !matches!(
            (self, mode),
            (Self::Mypy | Self::Tsc, Mode::Fix | Mode::FixUnsafe)
        )
    }

    /// Whether the tool formats rather than lints: its finding is "this file would change".
    pub const fn formats(self) -> bool {
        matches!(self, Self::Oxfmt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_type_checkers_never_fix() {
        for t in Tool::ALL {
            assert_eq!(Tool::from_name(t.name()), Some(t));
            assert!(t.applies(Mode::Check), "{t:?}");
        }
        assert!(!Tool::Mypy.applies(Mode::Fix) && !Tool::Tsc.applies(Mode::FixUnsafe));
        assert!(Tool::Ruff.applies(Mode::Fix));
    }
}
