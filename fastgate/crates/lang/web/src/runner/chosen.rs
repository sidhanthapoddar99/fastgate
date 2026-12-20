//! What a filter asks a test tool for. The tools match a regular expression against a case's
//! suites and name joined by spaces, where a case's ID joins them by ` > `. So the pattern here
//! takes every case the filter takes and sometimes more, and the results of the others are left
//! out when they are read.

use fastgate_run::contract::Filter;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Chosen {
    /// The one test file to run, or `None` for all of the target's.
    pub file: Option<PathBuf>,
    pub pattern: Option<String>,
}

impl Chosen {
    /// `None` when the filter names a case that no file of the checkout can hold.
    pub(super) fn of(
        root: &Path,
        cwd: &Path,
        paths: &[String],
        filter: Option<&Filter>,
    ) -> Option<Self> {
        let id = match filter {
            None => return Some(Self::default()),
            Some(Filter::Holds(texts)) => {
                return Some(Self {
                    file: None,
                    pattern: any_of(texts),
                });
            }
            Some(Filter::Case(id)) => id.0.as_str(),
        };
        // A path may hold a space, so the file is the first part that is one.
        let spaces = id.match_indices(' ').map(|(at, _)| at);
        let at = spaces
            .chain([id.len()])
            .find(|at| root.join(&id[..*at]).is_file())?;
        let file = root.join(&id[..at]);
        // The tool decides what `paths` means. Only a file that is surely inside may stand alone.
        let held = paths.is_empty() || paths.iter().any(|path| file.starts_with(cwd.join(path)));
        Some(Self {
            file: held.then_some(file),
            pattern: id.get(at + 1..).map(exact),
        })
    }
}

/// The pattern of the one case `name`, which can stand behind its project: `|project| name`.
fn exact(name: &str) -> String {
    let own = name
        .strip_prefix('|')
        .and_then(|rest| rest.split_once("| "));
    match own {
        Some((_, name)) => format!("{}$", loose(name)),
        None => format!("^{}$", loose(name)),
    }
}

/// The pattern of every case whose ID holds one of `texts`, or `None` when one of them has no
/// pattern, so every case runs.
fn any_of(texts: &[String]) -> Option<String> {
    let patterns: Option<Vec<String>> = texts.iter().map(|text| pattern(text)).collect();
    match patterns?.as_slice() {
        [one] => Some(one.clone()),
        several => Some(
            several
                .iter()
                .map(|p| format!("(?:{p})"))
                .collect::<Vec<_>>()
                .join("|"),
        ),
    }
}

/// The pattern of every case whose ID holds `text`, or `None` when no pattern says it: a `|` may
/// belong to the project, which the tools match nothing against.
fn pattern(text: &str) -> Option<String> {
    (!text.is_empty() && !text.contains('|')).then(|| loose(text))
}

/// A pattern that finds at least what `text` finds. The `#2` that tells two cases of one name
/// apart is not in the tool's name, so it may be missing, and so may each `>`.
fn loose(text: &str) -> String {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_digit());
    let (text, number) = match digits.strip_suffix('#') {
        Some(name) => (name, format!("(?:#{})?", &text[digits.len()..])),
        None => (text, String::new()),
    };
    let mut escaped = String::new();
    for c in text.chars() {
        if "\\^$.*+?()[]{}|".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    let parts: Vec<_> = (escaped.split(" >").map(|part| part.replace('>', ">?"))).collect();
    parts.join("(?: >)?") + &number
}

#[cfg(test)]
mod tests;
