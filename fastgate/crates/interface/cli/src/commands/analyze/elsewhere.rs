//! Words that a person types for a view of `fastgate analyze` that goes by another name. The
//! answer names the view, and nothing is read.

use crate::frame::spec::Failure;
use clap::{Arg, Command};
use fastgate_diag::{Diagnostic, codes::cli::UNKNOWN_COMMAND};

/// Each word with the command that shows what it asks for.
const WORDS: [(&str, &str); 5] = [
    ("targets", "fastgate analyze time --by target"),
    ("who", "fastgate analyze time --by starter"),
    ("disk", "fastgate analyze time --by day"),
    ("waits", "fastgate analyze machine"),
    ("cases", "fastgate times"),
];

/// Hidden, so neither the help nor the catalog lists them, and with any words after them.
pub(super) fn commands() -> Vec<Command> {
    let command = |(word, _): (&'static str, _)| {
        let rest = Arg::new("rest")
            .num_args(0..)
            .trailing_var_arg(true)
            .allow_hyphen_values(true);
        Command::new(word).hide(true).arg(rest)
    };
    WORDS.into_iter().map(command).collect()
}

pub(super) fn named(word: &str) -> Failure {
    let fault = |why| Diagnostic::error(&UNKNOWN_COMMAND, why);
    let view = WORDS.iter().find(|(known, _)| *known == word);
    match view {
        Some((_, view)) => fault(format!(
            "`fastgate analyze` has no command `{word}`: `{view}` shows it"
        ))
        .next(*view),
        None => fault(format!("`fastgate analyze` has no command `{word}`")),
    }
    .into()
}
