//! Compare an optional warm execution with the ordinary target's authoritative result.

mod credit;
mod gradle;
mod identity;
pub(in crate::commands) use identity::program as resolve_program;
pub(crate) mod mypy;
mod pytest;
mod scope;
pub(crate) mod server;

mod command;
pub(super) use command::launch;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Verify,
    Credit,
}

pub(crate) fn mode(matches: &clap::ArgMatches) -> Option<Mode> {
    if matches.get_flag("use-warm-tools") {
        Some(Mode::Credit)
    } else if matches.get_flag("verify-warm-tools") {
        Some(Mode::Verify)
    } else {
        None
    }
}

pub(super) fn requested(
    matches: &clap::ArgMatches,
    guard: fastgate_run::guard::Guard,
    audit: bool,
) -> Option<Mode> {
    (!audit && matches!(guard, fastgate_run::guard::Guard::Required))
        .then(|| mode(matches))
        .flatten()
}

use scope::Execution;

#[derive(Clone, Copy)]
enum Tool {
    Gradle,
    Pytest,
    Dmypy,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::Gradle => "gradle",
            Self::Pytest => "pytest",
            Self::Dmypy => "dmypy",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "gradle" => Some(Self::Gradle),
            "pytest" => Some(Self::Pytest),
            "dmypy" => Some(Self::Dmypy),
            _ => None,
        }
    }

    fn label(self) -> String {
        format!("warm-{}", self.name())
    }

    fn target(argv: &[String]) -> Option<Self> {
        if gradle::eligible(argv) {
            Some(Self::Gradle)
        } else if pytest::eligible(argv) {
            Some(Self::Pytest)
        } else {
            None
        }
    }
}
