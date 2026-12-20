//! The tools fastgate runs, and what a unit's config may say about each: which arguments fastgate
//! keeps for itself and the shape of a pinned version.
//!
//! fastgate never checks code itself: each tool is the project's own, at the version the unit
//! pins, and fastgate chooses what to give it and reads the report.

mod args;
mod language;
mod version;

pub(in crate::check) use args::refused_launcher;
pub use args::{refused, refused_unit_args};
pub use language::Language;
pub use version::is_version;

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
    /// `bun check`: TypeScript types over the whole project its `tsconfig.json` names, with
    /// TypeScript 7.1's rules, from Bun 1.5 on.
    BunCheck,
    /// Cargo Clippy diagnostics and build evidence.
    Clippy,
    /// Rust formatting for selected source files.
    Rustfmt,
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
    pub const ALL: [Tool; 9] = [
        Self::Ruff,
        Self::Mypy,
        Self::Ty,
        Self::Oxlint,
        Self::Oxfmt,
        Self::Tsc,
        Self::BunCheck,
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
            Self::BunCheck => "bun-check",
            Self::Clippy => "clippy",
            Self::Rustfmt => "rustfmt",
        }
    }

    /// The language whose changed files this tool's unit covers in `fastgate gate`, or `None` for a
    /// formatter, which never covers a file. The gate needs a passing unit of a changed file's
    /// language on each lint and typecheck rung it runs, or that rung could not run. A JavaScript
    /// file is covered by the TypeScript tools, so no tool names that language.
    pub const fn language(self) -> Option<Language> {
        match self {
            Self::Clippy => Some(Language::Rust),
            Self::Ruff | Self::Mypy | Self::Ty => Some(Language::Python),
            Self::Oxlint | Self::Tsc | Self::BunCheck => Some(Language::TypeScript),
            Self::Oxfmt | Self::Rustfmt => None,
        }
    }

    /// Whether this tool's pass on the `configured` rung proves the files it checked for the
    /// `asked` rung. A pass proves its own rung. Clippy also proves the typecheck rung from the
    /// lint rung, because it runs the compiler's whole type check before its lints, so a passing
    /// Clippy has type-checked every module it checked. Nothing proves the lint rung from another
    /// rung, and a formatter's rung never answers for lint.
    pub fn answers(self, configured: crate::select::Rung, asked: crate::select::Rung) -> bool {
        use crate::select::Rung;
        configured == asked
            || (self == Self::Clippy && configured == Rung::Lint && asked == Rung::Typecheck)
    }

    /// The tool a project most often runs for `language` on a gate rung, for a suggestion.
    pub const fn usual(language: Language, rung: crate::config::keys::gate::GateRung) -> Self {
        use crate::config::keys::gate::GateRung;
        match (language, rung) {
            (Language::Rust, _) => Self::Clippy,
            (Language::Python, GateRung::Lint) => Self::Ruff,
            (Language::Python, GateRung::Typecheck) => Self::Mypy,
            (Language::TypeScript | Language::JavaScript, GateRung::Lint) => Self::Oxlint,
            (Language::TypeScript | Language::JavaScript, GateRung::Typecheck) => Self::Tsc,
        }
    }

    /// The program to launch for this tool.
    pub const fn executable(self) -> &'static str {
        match self {
            Self::Clippy => "cargo",
            Self::BunCheck => "bun",
            other => other.name(),
        }
    }

    /// Whether the pinned Rust toolchain supplies this tool.
    pub const fn rust(self) -> bool {
        matches!(self, Self::Clippy | Self::Rustfmt)
    }

    pub const fn discovery(self) -> Discovery {
        match self {
            Self::Ruff => {
                Discovery::Lists(&["check", "--show-files", "--no-cache", "--force-exclude"])
            }
            Self::Oxlint => Discovery::Lists(&["--debug=files"]),
            Self::Oxfmt | Self::Rustfmt => Discovery::GivenFiles,
            Self::Mypy | Self::Ty => Discovery::Walks,
            Self::Tsc | Self::BunCheck | Self::Clippy => Discovery::ProjectFile,
        }
    }

    /// Whether the tool can keep state between runs in fastgate's home, so a unit has two passes,
    /// one checked with the state and one without, and a fresh failure clears both.
    pub const fn keeps_state(self) -> bool {
        matches!(self, Self::Mypy | Self::BunCheck)
    }

    /// Whether the tool checks TypeScript's whole program from its `tsconfig.json`.
    pub const fn checks_typescript(self) -> bool {
        matches!(self, Self::Tsc | Self::BunCheck)
    }

    /// Whether the tool formats rather than lints: its finding is "this file would change".
    pub const fn formats(self) -> bool {
        matches!(self, Self::Oxfmt | Self::Rustfmt)
    }
}

#[cfg(test)]
mod tests {
    use super::Tool;
    use crate::select::Rung;

    #[test]
    fn only_lint_clippy_answers_another_rung() {
        assert!(Tool::Clippy.answers(Rung::Lint, Rung::Typecheck));
        assert!(!Tool::Clippy.answers(Rung::Typecheck, Rung::Lint));
        assert!(!Tool::Clippy.answers(Rung::Format, Rung::Typecheck));
        for tool in Tool::ALL {
            assert!(tool.answers(Rung::Lint, Rung::Lint));
            assert!(!tool.answers(Rung::Format, Rung::Lint));
            if tool != Tool::Clippy {
                assert!(!tool.answers(Rung::Lint, Rung::Typecheck), "{tool:?}");
            }
        }
    }
}
