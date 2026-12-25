//! What an old target becomes: a check of its language, a group of tests, or a command of the
//! project's own.

use crate::config::form::keys::words::Language;
use crate::config::keys::project::TypeScriptChecker;
use crate::config::keys::target::{Rung, Runner, TargetDef};

/// The three checks that come with a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::config::migrate::form) enum CheckKind {
    Lint,
    Format,
    Typecheck,
}

impl CheckKind {
    pub(crate) const ALL: [Self; 3] = [Self::Lint, Self::Format, Self::Typecheck];

    /// The key in a boundary and in a language's file.
    pub(crate) const fn key(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Format => "format",
            Self::Typecheck => "typecheck",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::config::migrate::form) enum Role {
    Check(CheckKind),
    Suite,
    Command,
    Parts,
    /// Unity, which has no place in the new form.
    Nothing,
}

pub(in crate::config::migrate::form) fn role(def: &TargetDef) -> Role {
    match def.runner {
        Runner::Command => Role::Command,
        Runner::Parts => Role::Parts,
        Runner::Unity => Role::Nothing,
        Runner::Rust
        | Runner::Go
        | Runner::Pytest
        | Runner::Vitest
        | Runner::Jest
        | Runner::Bun
        | Runner::Cmake
        | Runner::Dotnet => Role::Suite,
        Runner::Ruff | Runner::Oxlint | Runner::Clippy => Role::Check(match def.rung {
            Rung::Format => CheckKind::Format,
            Rung::Typecheck => CheckKind::Typecheck,
            _ => CheckKind::Lint,
        }),
        Runner::Oxfmt | Runner::Rustfmt => Role::Check(CheckKind::Format),
        Runner::Mypy | Runner::Ty | Runner::Tsc | Runner::BunCheck => {
            Role::Check(CheckKind::Typecheck)
        }
    }
}

pub(in crate::config::migrate::form) fn language(runner: Runner) -> Option<Language> {
    Some(match runner {
        Runner::Rust | Runner::Clippy | Runner::Rustfmt => Language::Rust,
        Runner::Go => Language::Go,
        Runner::Pytest | Runner::Ruff | Runner::Mypy | Runner::Ty => Language::Python,
        Runner::Vitest | Runner::Jest | Runner::Bun => Language::TypeScript,
        Runner::Oxlint | Runner::Oxfmt | Runner::Tsc | Runner::BunCheck => Language::TypeScript,
        Runner::Cmake => Language::C,
        Runner::Dotnet => Language::CSharp,
        Runner::Command | Runner::Parts | Runner::Unity => return None,
    })
}

/// Whether the runner's tests are files that it knows by their names. The tests of other languages
/// stand in the code.
pub(in crate::config::migrate::form) fn by_name(runner: Runner) -> bool {
    matches!(
        language(runner),
        Some(Language::Python | Language::TypeScript)
    )
}

/// The tool's word under `tools:`.
pub(in crate::config::migrate::form) fn tool(
    runner: Runner,
    checker: Option<TypeScriptChecker>,
) -> &'static str {
    match (runner, checker) {
        (Runner::BunCheck, None)
        | (Runner::BunCheck | Runner::Tsc, Some(TypeScriptChecker::BunCheck)) => "bun",
        (Runner::BunCheck | Runner::Tsc, _) => "tsc",
        (runner, _) => runner.name(),
    }
}

/// The endings of a language's files.
pub(in crate::config::migrate::form) const fn endings(
    language: Language,
) -> &'static [&'static str] {
    match language {
        Language::Rust => &["rs"],
        Language::Python => &["py", "pyi"],
        Language::TypeScript => &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        Language::JavaScript => &["js", "jsx", "mjs", "cjs"],
        Language::Go => &["go"],
        Language::C => &["c", "cc", "cpp", "cxx", "h", "hh", "hpp", "hxx"],
        Language::CSharp => &["cs"],
    }
}
