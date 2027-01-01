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
    match &error.kind {
        Kind::UnknownKey { allowed } => before(word, allowed).or_else(|| unknown(word, above)),
        Kind::WrongType => wrong_type(word),
        _ => None,
    }
}

/// A word of the form before this one, the key of today that takes its part, and what to say when it
/// is more than another name.
type Before = (&'static str, &'static str, Option<&'static str>);

/// The first line counts whose key the place knows, so nobody is sent to a key that is unknown
/// there too.
const BEFORE: &[Before] = &[
    ("budget", "case-limit", None),
    (
        "cache-inputs",
        "reuse",
        Some("is called `reuse`: `never` is `false` now"),
    ),
    ("case-prefixes", "only", None),
    ("command", "run", None),
    ("command", "files", Some(A_COMMAND)),
    ("command", "custom", Some(A_COMMAND)),
    ("cwd", "root", None),
    ("filter", "only", None),
    ("inputs", "reads", None),
    ("needs", "depends-on", Some("is gone: write `depends-on`")),
    (
        "needs",
        "after",
        Some("is gone: write `recipes`, `resources` or `after`"),
    ),
    ("needs", "recipes", Some("is gone: write `recipes`")),
    ("outputs", "writes", None),
    ("rewrites", "writes", None),
    ("run-ignored", "ignored", None),
    ("runner", "tool", None),
    (
        "runner",
        "language",
        Some("is gone: write `language`, which brings its tools"),
    ),
    ("runs", "run", None),
    (
        "selection",
        "when",
        Some("is called `when`: `opt-in` is `asked` now, and `affected` is `change`"),
    ),
    ("stop", "cleanup", None),
    (
        "target",
        "test",
        Some("is gone: write a group under `test`, or a command under `custom`"),
    ),
    (
        "target",
        "min-version",
        Some("is gone: write its tests in a file of `.fastgate/boundaries/`"),
    ),
    ("threads", "parallel", Some("is gone: write `parallel`")),
    ("timeout", "limit", None),
];

const A_COMMAND: &str = "is gone: write a command under `custom`, with `run`";

fn before(word: &str, allowed: &[String]) -> Option<String> {
    let known = |key: &str| allowed.iter().any(|allowed| allowed == key);
    let mut lines = BEFORE.iter().filter(|(old, ..)| *old == word);
    let (_, key, says) = lines.find(|(_, key, _)| known(key))?;
    Some(match says {
        None => format!("`{word}` is called `{key}`"),
        Some(says) => format!("`{word}` {says}"),
    })
}

/// What became of each word that `quiet` had.
const QUIET: &str = "`quiet` is gone: remove it, and ignore each kind of warning with \
                     `fastgate improve set <FG code> ignored --reason \"…\"`. The codes are FG2044 \
                     for `outside-boundaries`, FG2045 for `other-boundary`, FG2044 and FG2045 for \
                     `project-dir-check`, FG2046 for `unowned-code`, FG2048 for `ignored-read`, \
                     FG2049 for `tracked-ignored`, FG2051 for `unwatched-folder` and FG2052 for \
                     `runtime-watch`";

/// The keys of the home's file that a project's file has not.
const OF_THE_COMPUTER: [&str; 7] = [
    "check-updates",
    "show-insights",
    "ask-to-report",
    "reserve",
    "ram",
    "retention",
    "log",
];

fn unknown(word: &str, above: &[&str]) -> Option<String> {
    let parent = above.last().copied().unwrap_or_default();
    let check = matches!(parent, "lint" | "format" | "typecheck");
    let text = match (word, parent) {
        ("tier" | "default-tier", _) => {
            "there are no tiers: give a group of tests `when: asked`, and it runs only by its name"
        }
        ("quiet", "") => QUIET,
        ("run-graph", "") => "remove `run-graph`, the graph always decides reuse",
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
        // Of a service, whose place is its file, `services` and its name.
        ("root" | "cwd", _) if matches!(above, ["resources", _, "services", _]) => {
            "the commands of a service start in the project's main folder, so it has no `root`. Write \
             `[sh, -c, 'cd web && ...']`"
        }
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
