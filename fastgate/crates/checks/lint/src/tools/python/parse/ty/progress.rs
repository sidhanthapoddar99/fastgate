//! Read coverage from ty's verbose log without including raw log text in failures.

use std::collections::BTreeSet;
use std::path::{Component, Path};

pub(super) struct Inventory {
    pub(super) sources: Vec<String>,
    pub(super) roots: Vec<String>,
}

#[derive(Default)]
struct Progress {
    indexed: Option<usize>,
    finished: bool,
    sources: Vec<String>,
    roots: BTreeSet<String>,
}

pub(super) fn read(stderr: &str) -> Result<Inventory, String> {
    let mut progress = Progress::default();
    for (level, text) in stderr.lines().filter_map(log_record) {
        progress.record(level, text)?;
    }
    if !progress.finished || progress.indexed != Some(progress.sources.len()) {
        return Err("incomplete ty check inventory".into());
    }
    Ok(Inventory {
        sources: progress.sources,
        roots: progress.roots.into_iter().collect(),
    })
}

impl Progress {
    fn record(&mut self, level: &str, text: &str) -> Result<(), String> {
        if level == "ERROR" {
            return Err("ty reported a failure of its own".into());
        }
        if level == "WARN" {
            return Ok(()); // Its remark on a setting, such as one of two config files that it left.
        }
        if let Some(count) = text.strip_prefix("Indexed ").filter(|_| level == "INFO") {
            let count = count
                .split_once(" file(s) in ")
                .and_then(|(count, _)| count.parse().ok())
                .ok_or("invalid ty inventory count")?;
            if self.indexed.replace(count).is_some() {
                return Err("repeated ty inventory count".into());
            }
        } else if let Some(path) = quoted(text, "Checking file '", "'") {
            if self.indexed.is_none() || self.finished {
                return Err("ty listed a source outside the check".into());
            }
            self.sources.push(absolute(path)?);
        } else if text.starts_with("Checking all files took ") {
            if self.indexed.is_none() || self.finished {
                return Err("invalid ty check completion".into());
            }
            self.finished = true;
        } else if let Some(path) = search_root(text) {
            self.roots.insert(absolute(path)?);
        }
        Ok(())
    }
}

/// The level and the message of a record, which ty starts with a UTC date and time. `None` for a line
/// that is no record, which says nothing of the check.
fn log_record(line: &str) -> Option<(&str, &str)> {
    let mut parts = line.splitn(4, ' ');
    let date = parts.next()?;
    let time = parts.next()?;
    let level = parts.next()?;
    let text = parts.next()?;
    (date.len() == 10
        && date
            .as_bytes()
            .iter()
            .all(|b| b.is_ascii_digit() || *b == b'-')
        && time
            .as_bytes()
            .iter()
            .all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.'))
        && matches!(level, "ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE"))
    .then_some((level, text))
}

fn quoted<'a>(text: &'a str, prefix: &str, suffix: &str) -> Option<&'a str> {
    text.strip_prefix(prefix)?.strip_suffix(suffix)
}

fn search_root(text: &str) -> Option<&str> {
    let root = text.strip_prefix("Adding new file root '")?;
    let (path, kind) = root.rsplit_once("' of kind ")?;
    matches!(kind, "Project" | "SearchPath").then_some(path)
}

fn absolute(path: &str) -> Result<String, String> {
    if !Path::new(path).is_absolute()
        || Path::new(path)
            .components()
            .any(|part| part == Component::ParentDir)
        || path.len() > 4096
        || path.contains(['\r', '\n', '\0'])
    {
        return Err("invalid path in the ty check inventory".into());
    }
    Ok(path.to_owned())
}
