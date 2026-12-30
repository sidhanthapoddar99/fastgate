//! A folder's descendants occupy a contiguous run of sorted paths.

use super::Check;
use super::files::under;
use super::template::{Pattern, ancestors};
use fastgate_diag::Location;
use fastgate_workspace::config::build::inspect::Contents;
use std::collections::BTreeMap;

pub(super) fn check(
    check: &mut Check<'_>,
    folder: Pattern<'_>,
    contents: &Contents,
) -> Result<(), String> {
    let (only, entries) = entries(contents)?;
    let paths = check.paths;
    check.hidden(&folder);
    let mut folders = BTreeMap::new();
    let mut previous = "";
    for path in under(&paths.names, folder.prefix) {
        for (dir, full) in children(path) {
            if previous.starts_with(full) {
                continue;
            }
            let Some(values) = folder.bind_folder(dir) else {
                continue;
            };
            // Stays empty when every child is an exception.
            let row: &mut Option<Vec<&str>> = folders.entry(dir).or_default();
            if check.exempt(dir, &values) | check.exempt(full, &values) {
                continue;
            }
            let unexpected = row.get_or_insert_default();
            if let Some(why) = paths.blocked.get(full) {
                check.unread(full, why, false);
            }
            let child = &full[dir.len()..];
            if entries.iter().any(|p| p.matches(child, &values)) != only {
                unexpected.push(child);
            }
        }
        previous = path;
    }
    for (dir, row) in folders {
        let Some(unexpected) = row else {
            check.counts.excepted += 1;
            continue;
        };
        check.counts.places += 1;
        if !unexpected.is_empty() {
            let values = folder.bind_folder(dir).unwrap_or_default();
            let names = entries.iter().map(|p| p.fill(&values)).collect::<Vec<_>>();
            let what = if only { "allows only" } else { "forbids" };
            let why = format!(
                "found {} here, this folder {what} {}",
                unexpected.join(", "),
                names.join(", ")
            );
            check.problem(Location::file(dir), why);
        }
    }
    Ok(())
}

fn entries(contents: &Contents) -> Result<(bool, Vec<Pattern<'_>>), String> {
    let (only, entries) = match contents {
        Contents::Only(paths) => (true, paths),
        Contents::Never(paths) => (false, paths),
    };
    let entries = entries
        .iter()
        .map(Pattern::path)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((only, entries))
}

/// Each parent and its immediate child on the way to a real or proposed file.
pub(super) fn children(path: &str) -> impl Iterator<Item = (&str, &str)> {
    ancestors(path)
        .filter(move |&dir| dir != path)
        .map(move |dir| {
            let full = match path[dir.len()..].find('/') {
                Some(end) => &path[..=dir.len() + end],
                None => path,
            };
            (dir, full)
        })
}
