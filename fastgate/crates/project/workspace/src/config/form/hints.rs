//! What a fault says beside its place, where the config had another word before or where a word
//! stands in the wrong file.

use crate::config::de::{DeError, Kind};
use fastgate_diag::Diagnostic;

/// The diagnostic of one error, with the word to write instead when there is one.
pub(super) fn diagnostic(error: &DeError) -> Diagnostic {
    let fault = error.to_diagnostic();
    let path: Vec<&str> = error.key.split('.').collect();
    match (&error.kind, hint(error, &path)) {
        (_, None) => fault,
        (Kind::UnknownKey { .. }, Some(hint)) => {
            let source = error.source.clone().unwrap_or_default();
            source.place(Diagnostic::error(fault.code, hint), &error.key)
        }
        (_, Some(hint)) => fault.note(hint),
    }
}

fn hint(error: &DeError, path: &[&str]) -> Option<String> {
    let (word, above) = path.split_last()?;
    match error.kind {
        Kind::UnknownKey { .. } => unknown(word, above),
        Kind::WrongType => wrong_type(word),
        _ => None,
    }
}

/// The keys of the home's file that a project's file has not.
const OF_THE_COMPUTER: [&str; 7] = [
    "check-updates",
    "show-insights",
    "run-graph",
    "reserve",
    "ram",
    "retention",
    "log",
];

fn unknown(word: &str, above: &[&str]) -> Option<String> {
    let parent = above.last().copied().unwrap_or_default();
    let makes = matches!(above.first(), Some(&"recipes" | &"resources"));
    let check = matches!(parent, "lint" | "format" | "typecheck");
    let text = match (word, parent) {
        ("needs", _) if makes => "`needs` is gone: write `depends-on`",
        ("needs", _) => "`needs` is gone: write `recipes`, `resources` or `after`",
        ("stop", _) => "`stop` is called `cleanup`",
        ("runs", _) => "`runs` is called `run`",
        ("threads", _) => "`threads` is gone: write `parallel`",
        ("budget", _) => "`budget` is called `case-limit`",
        ("timeout", _) => "`timeout` is called `limit`",
        ("tier" | "default-tier", _) => {
            "there are no tiers: give a group of tests `when: asked`, and it runs only by its name"
        }
        (key, "") if OF_THE_COMPUTER.contains(&key) => {
            return Some(format!(
                "`{key}` belongs to the computer: write it in `~/.fastgate/fastgate.yaml`"
            ));
        }
        ("args", _) if check => "words for the tool are called `flags`",
        ("recipes" | "resources", "lint" | "format") => {
            return Some(format!("{parent} waits for nothing"));
        }
        ("resources", "typecheck") => "a type check uses no service",
        ("typecheck", "javascript") => "JavaScript has no type check",
        ("tools", "rust") => {
            "Rust has one linter, one formatter and one test runner, so there is no `tools`"
        }
        _ => return None,
    };
    Some(text.to_owned())
}

fn wrong_type(word: &str) -> Option<String> {
    let text = match word {
        "language" => "one boundary has one language; make a second boundary",
        "args" => "`args` gives `{name}` a value; words for the tool are called `flags`",
        _ => return None,
    };
    Some(text.to_owned())
}
