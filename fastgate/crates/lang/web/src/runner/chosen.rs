//! What a filter asks a test tool for. The tools match a regular expression against a case's
//! suites and name joined by spaces, where a case's ID joins them by ` > `. So the pattern here
//! takes every case the filter takes and sometimes more, and the results of the others are left
//! out when they are read.

use fastgate_run::CaseId;
use fastgate_run::contract::Filter;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Chosen {
    /// The test files that one case can be in, or none for all of the target's.
    pub files: Vec<PathBuf>,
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
                    files: Vec::new(),
                    pattern: any_of(texts),
                });
            }
            Some(Filter::Files(selection)) => {
                let files = selection.only_operands().unwrap_or_default();
                return Some(Self {
                    files: files.iter().map(|file| root.join(file)).collect(),
                    pattern: None,
                });
            }
            Some(Filter::Case(id)) => id,
        };
        // Only the tool's report tells which of them holds the case, by its whole ID.
        let ways = id.in_files(root);
        let files: Vec<_> = ways.iter().map(|(file, _)| root.join(file)).collect();
        // The tool decides what `paths` means. Only a file that is surely inside may stand alone.
        let inside = |file: &PathBuf| paths.iter().any(|path| file.starts_with(cwd.join(path)));
        let held = paths.is_empty() || files.iter().all(inside);
        let names = ways.iter().map(|(_, name)| *name);
        let patterns = names.map(|name| (!name.is_empty()).then(|| exact(name)));
        (!files.is_empty()).then(|| Self {
            pattern: either(patterns),
            files: if held { files } else { Vec::new() },
        })
    }
}

/// Whether a run with `filter` surely takes `case` of `root`, whose ID the filter takes: a pattern
/// reads the names of the case and its suites alone. The ID also holds the file, the project and
/// the number that tells two cases of one name apart.
pub(super) fn surely(root: &Path, filter: &Filter, case: &CaseId) -> bool {
    let Filter::Holds(texts) = filter else {
        return true;
    };
    // Without a pattern every case runs, and its ID decides.
    if any_of(texts).is_none() {
        return true;
    }
    let ways = case.in_files(root);
    let Some((_, name)) = ways.last() else {
        return false;
    };
    let name = within_project(name).unwrap_or(name);
    let (plain, _) = numbered(name);
    // The pattern of a text that ends with a number finds the name without one.
    let holds = |text: &String| match numbered(text) {
        (_, Some(_)) => name.contains(text.as_str()),
        (_, None) => plain.contains(text.as_str()),
    };
    texts.iter().any(holds)
}

/// The name of a case behind its project, as in `|project| name`.
fn within_project(name: &str) -> Option<&str> {
    let (_, name) = name.strip_prefix('|')?.split_once("| ")?;
    Some(name)
}

/// `text` without the `#2` at its end that tells two cases of one name apart, and that number.
fn numbered(text: &str) -> (&str, Option<&str>) {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_digit());
    let name = digits.strip_suffix('#');
    name.map_or((text, None), |name| (name, Some(&text[digits.len()..])))
}

/// The pattern of the one case `name`, which can stand behind its project: `|project| name`.
fn exact(name: &str) -> String {
    match within_project(name) {
        Some(name) => format!("{}$", loose(name)),
        None => format!("^{}$", loose(name)),
    }
}

/// The pattern of every case whose ID holds one of `texts`, or `None` when one of them has no
/// pattern, so every case runs.
fn any_of(texts: &[String]) -> Option<String> {
    either(texts.iter().map(|text| pattern(text)))
}

/// The pattern of what any of `patterns` finds, or `None` when one of them is missing.
fn either(patterns: impl Iterator<Item = Option<String>>) -> Option<String> {
    let patterns: Option<Vec<String>> = patterns.collect();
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
    let (text, number) = numbered(text);
    let number = number.map_or_else(String::new, |number| format!("(?:#{number})?"));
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
