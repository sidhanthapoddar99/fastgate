//! The kinds of check that a run holds, in the order it takes them: lint, types, tests, and the
//! project's own checks.

use clap::{Arg, ArgAction, ArgMatches, builder::PossibleValuesParser};
use fastgate_workspace::select::Rung;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Step {
    Lint,
    Typecheck,
    Test,
    Check,
}

impl Step {
    pub(crate) const ALL: [Self; 4] = [Self::Lint, Self::Typecheck, Self::Test, Self::Check];

    /// Its name in the config and in the stored records.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Typecheck => "typecheck",
            Self::Test => "test",
            Self::Check => "check",
        }
    }

    /// The word that `--only` takes for it, and that a report prints.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Typecheck => "types",
            Self::Test => "tests",
            Self::Check => "checks",
        }
    }

    pub(crate) fn of_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|step| step.word() == word)
    }

    /// The kinds that the flag of [`only`] names, none without it.
    pub(crate) fn chosen(args: &ArgMatches) -> BTreeSet<Self> {
        let words = args.get_many::<String>("only").into_iter().flatten();
        words.filter_map(|word| Self::of_word(word)).collect()
    }

    /// The one that runs the checks of `rung`.
    pub(crate) fn of(rung: Rung) -> Self {
        match rung {
            Rung::Lint | Rung::Format => Self::Lint,
            Rung::Typecheck => Self::Typecheck,
            Rung::Test => Self::Test,
            Rung::Check => Self::Check,
        }
    }

    /// The rungs of the config whose checks run on it.
    pub(crate) fn rungs(self) -> &'static [Rung] {
        match self {
            Self::Lint => &[Rung::Lint, Rung::Format],
            Self::Typecheck => &[Rung::Typecheck],
            Self::Test => &[Rung::Test],
            Self::Check => &[Rung::Check],
        }
    }
}

/// The flag `--only <KIND,...>`, whose error names the four words.
pub(crate) fn only(help: &'static str) -> Arg {
    Arg::new("only")
        .long("only")
        .value_name("KIND")
        .action(ArgAction::Append)
        .value_delimiter(',')
        .value_parser(PossibleValuesParser::new(Step::ALL.map(Step::word)))
        .help(help)
}

/// `lint`, `lint and types`, or `lint, types and checks`.
pub(crate) fn listed(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

#[test]
fn the_config_knows_the_order_of_the_steps() {
    let turns = Step::ALL.iter().flat_map(|step| step.rungs());
    let turns: Vec<u8> = turns.map(|rung| rung.turn()).collect();
    assert!(turns.is_sorted(), "{turns:?}");
    for step in Step::ALL {
        assert!(step.rungs().iter().all(|rung| Step::of(*rung) == step));
        assert_eq!(Step::of_word(step.word()), Some(step));
    }
}
