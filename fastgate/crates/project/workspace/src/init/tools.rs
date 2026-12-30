//! Which checks a part of the code gets without a word in the config, because the project has a
//! tool for them.

use crate::config::form::facts::{Brings, Facts};
use crate::config::form::keys::words::Language;
use crate::config::keys::target::Runner;

/// The kinds of check beside the tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Lint,
    Format,
    Typecheck,
}

impl Kind {
    pub(super) const ALL: [Self; 3] = [Self::Lint, Self::Format, Self::Typecheck];

    /// The tools that fastgate has for it.
    const fn tools(self, language: Language) -> &'static [Runner] {
        match (language, self) {
            (Language::Rust, Self::Lint | Self::Typecheck) => &[Runner::Clippy],
            (Language::Rust, Self::Format) => &[Runner::Rustfmt],
            (Language::Python, Self::Lint) => &[Runner::Ruff],
            (Language::Python, Self::Typecheck) => &[Runner::Mypy, Runner::Ty],
            (Language::TypeScript | Language::JavaScript, Self::Lint) => &[Runner::Oxlint],
            (Language::TypeScript | Language::JavaScript, Self::Format) => &[Runner::Oxfmt],
            (Language::TypeScript, Self::Typecheck) => &[Runner::Tsc, Runner::BunCheck],
            _ => &[],
        }
    }

    /// Whether the code in the folder `at` gets it.
    pub(super) fn comes(self, facts: &Facts<'_>, language: Language, at: &str) -> bool {
        self.runner(facts, language, at).is_some()
    }

    pub(super) fn runner(self, facts: &Facts<'_>, language: Language, at: &str) -> Option<Runner> {
        self.tools(language)
            .iter()
            .copied()
            .find(|runner| facts.brings(at, *runner) == Brings::Yes)
    }
}

/// The tool that runs the tests in `at` when the config names none. Python has only one.
pub(super) fn usual_tests(facts: &Facts<'_>, language: Language, at: &str) -> Option<Runner> {
    let choice: &[Runner] = match language {
        Language::Rust => &[Runner::Rust],
        Language::Python => return Some(Runner::Pytest),
        Language::TypeScript | Language::JavaScript => &[Runner::Vitest, Runner::Jest, Runner::Bun],
        Language::Go => &[Runner::Go],
        Language::C => &[Runner::Cmake],
        Language::CSharp => &[Runner::Dotnet],
    };
    let mut choice = choice.iter().copied();
    choice.find(|runner| facts.brings(at, *runner) == Brings::Yes)
}
