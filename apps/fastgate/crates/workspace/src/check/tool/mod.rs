//! The tools fastgate runs, and what it knows about each: what its exit codes mean,
//! how it prints its version and which arguments fastgate keeps for itself.
//!
//! fastgate never checks code itself: each tool is the project's own, at the version the unit
//! pins, and fastgate chooses what to give it and reads the report.

mod args;
mod exits;
mod version;

pub(in crate::check) use args::refused_launcher;
pub use args::{Argv, refused, refused_unit_args};
pub use exits::{Exit, meaning};
pub use version::{is_version, version_in};

use serde::Serialize;

/// One tool fastgate knows how to run and read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tool {
    /// `ruff check`: Python lint, a JSON report.
    Ruff,
    /// `mypy`: Python types over the whole unit, one JSON object per line.
    Mypy,
    /// `ty check`: Python types over the whole unit, a SARIF report.
    Ty,
    /// `oxlint`: JavaScript and TypeScript lint, a JSON report.
    Oxlint,
    /// `oxfmt`: formatting of every kind it supports; `--check` names each file it would change.
    Oxfmt,
    /// `tsc --noEmit`: TypeScript types over the whole project its `tsconfig.json` names.
    Tsc,
    /// Cargo Clippy diagnostics and build evidence.
    Clippy,
    /// Rust formatting for selected source files.
    Rustfmt,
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
    pub const ALL: [Tool; 8] = [
        Self::Ruff,
        Self::Mypy,
        Self::Ty,
        Self::Oxlint,
        Self::Oxfmt,
        Self::Tsc,
        Self::Clippy,
        Self::Rustfmt,
    ];

    /// The name a unit's `runner` uses.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ruff => "ruff",
            Self::Mypy => "mypy",
            Self::Ty => "ty",
            Self::Oxlint => "oxlint",
            Self::Oxfmt => "oxfmt",
            Self::Tsc => "tsc",
            Self::Clippy => "clippy",
            Self::Rustfmt => "rustfmt",
        }
    }

    /// The program to launch for this tool.
    pub const fn executable(self) -> &'static str {
        match self {
            Self::Clippy => "cargo",
            other => other.name(),
        }
    }

    /// Whether the pinned Rust toolchain supplies this tool.
    pub const fn rust(self) -> bool {
        matches!(self, Self::Clippy | Self::Rustfmt)
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    pub const fn discovery(self) -> Discovery {
        match self {
            Self::Ruff => {
                Discovery::Lists(&["check", "--show-files", "--no-cache", "--force-exclude"])
            }
            Self::Oxlint => Discovery::Lists(&["--debug=files"]),
            Self::Oxfmt | Self::Rustfmt => Discovery::GivenFiles,
            Self::Mypy | Self::Ty => Discovery::Walks,
            Self::Tsc | Self::Clippy => Discovery::ProjectFile,
        }
    }

    /// Whether the tool has anything to do in `mode`: a type checker cannot fix. A caller leaves
    /// such a unit out of the run; one given anyway has not run.
    pub const fn applies(self, mode: Mode) -> bool {
        !matches!(
            (self, mode),
            (
                Self::Mypy | Self::Ty | Self::Tsc | Self::Clippy | Self::Rustfmt,
                Mode::Fix | Mode::FixUnsafe
            )
        )
    }

    /// Whether the tool formats rather than lints: its finding is "this file would change".
    pub const fn formats(self) -> bool {
        matches!(self, Self::Oxfmt | Self::Rustfmt)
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
