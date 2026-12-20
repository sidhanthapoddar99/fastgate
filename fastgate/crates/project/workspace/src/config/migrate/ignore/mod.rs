//! Finish the layout conversion on the planned texts, before any file is written.

mod cache_table;
mod lines;
mod reads;

use super::{Planned, layout, project, scan::extract_comments, shown_path};
use crate::config::load::{
    boundary_file,
    folder::{FASTIGNORE, OLD_FASTIGNORE, Part},
};
use fastgate_diag::Diagnostic;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use toml_edit::DocumentMut;

type Result<T> = std::result::Result<T, Vec<Diagnostic>>;

pub(super) fn plan(
    root: &Path,
    files: &[PathBuf],
    mut changes: Vec<Planned>,
    in_folder: bool,
    version: Option<&str>,
) -> Result<Vec<Planned>> {
    let old = root.join(OLD_FASTIGNORE);
    let previous = if in_folder {
        project::existing(&old)?
    } else {
        None
    };
    let rules = convert_documents(root, files, &mut changes, in_folder)?;
    if previous.is_some() || rules.changed() {
        write_rules(root, &mut changes, previous.as_deref(), rules)?;
    }
    if let Some(text) = previous {
        changes.push(Planned::new(old, OLD_FASTIGNORE, Some(text), None));
    }
    if version.is_some() {
        let migrating = !changes.is_empty();
        let fastignore = root.join(FASTIGNORE).is_file();
        edit(root, &files[0], &mut changes, |doc| {
            // A config this release no longer reads is raised even when nothing else moves.
            let raise = migrating
                || match doc.get("general").and_then(|g| g.get("min-version")) {
                    Some(held) => layout::older_than_read(held),
                    None => fastignore,
                };
            if !raise {
                return Ok(Vec::new());
            }
            layout::raise_min_version(doc, version).map(|()| Vec::new())
        })?;
    }
    changes.sort_by_key(|change| (change.new_text.is_none(), change.old_text.is_some()));
    Ok(changes)
}

fn convert_documents(
    root: &Path,
    files: &[PathBuf],
    changes: &mut Vec<Planned>,
    in_folder: bool,
) -> Result<lines::Rules> {
    let mut rules = lines::Rules::default();
    let mut defaults = reads::Inherited::default();
    let mut docs: Vec<_> = documents(root, files, changes, in_folder)?
        .into_iter()
        .collect();
    docs.sort_by_key(|path| Part::of(root, path) != Some(Part::Boundary));
    for path in docs {
        edit(root, &path, changes, |doc| {
            let relative = shown_path(root, &path);
            let boundary = boundary_file::name_of(&relative);
            let dropped = match boundary {
                None => rules.take(doc, &path)?,
                Some(_) => Vec::new(),
            };
            defaults.apply(root, doc, boundary).map(|()| dropped)
        })?;
    }
    Ok(rules)
}

fn documents(
    root: &Path,
    files: &[PathBuf],
    changes: &[Planned],
    in_folder: bool,
) -> Result<BTreeSet<PathBuf>> {
    let mut docs: BTreeSet<_> = files.iter().cloned().collect();
    if in_folder {
        let boundary = |path: &PathBuf| Part::of(root, path) == Some(Part::Boundary);
        docs.extend(
            project::entries(&root.join(boundary_file::FOLDER))?
                .into_iter()
                .filter(boundary),
        );
        docs.extend(changes.iter().map(|c| c.path.clone()).filter(boundary));
    }
    Ok(docs)
}

/// Read the result of any prior conversion, retaining the original for the diff and write check.
fn current(path: &Path, changes: &[Planned]) -> Result<Option<String>> {
    match changes.iter().find(|change| change.path == path) {
        Some(change) => Ok(change.new_text.clone()),
        None => project::existing(path),
    }
}

fn replace(
    root: &Path,
    path: &Path,
    mut old: Option<String>,
    text: String,
    changes: &mut Vec<Planned>,
) {
    if old.as_ref() == Some(&text) {
        return;
    }
    if let Some(index) = changes.iter().position(|c| c.path == path) {
        old = changes.remove(index).old_text;
    }
    let shown = shown_path(root, path);
    changes.push(Planned::new(
        path.into(),
        &shown.to_string_lossy(),
        old,
        Some(text),
    ));
}

fn edit(
    root: &Path,
    path: &Path,
    changes: &mut Vec<Planned>,
    update: impl FnOnce(&mut DocumentMut) -> std::result::Result<Vec<String>, String>,
) -> Result<()> {
    let Some(text) = current(path, changes)? else {
        return Ok(());
    };
    let plain = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let why = |why: String| project::refused(root, format!("{}: {why}", path.display()));
    let mut doc = plain
        .parse::<DocumentMut>()
        .map_err(|e| why(e.message().into()))?;
    let before = doc.to_string();
    let dropped = update(&mut doc).map_err(why)?;
    let mut after = doc.to_string();
    if after != before {
        if !path.starts_with(root) {
            return Err(why("move the settings into the project first".into()));
        }
        keep_comments(&before, &mut after, &dropped);
        let new_text = project::like(&text, after);
        replace(root, path, Some(text), new_text, changes);
    }
    Ok(())
}

/// A removed key may own comments on the key itself or between its array entries. Those keep
/// their text at the end of the file, except the comments in `dropped`, which went with a key whose
/// values left the file.
fn keep_comments(before: &str, after: &mut String, dropped: &[String]) {
    let mut held = std::collections::BTreeMap::new();
    let kept = extract_comments(after)
        .into_iter()
        .map(|(_, comment)| comment);
    for comment in kept.chain(dropped.iter().map(String::as_str)) {
        *held.entry(comment.to_owned()).or_insert(0usize) += 1;
    }
    for (_, comment) in extract_comments(before) {
        if let Some(count) = held.get_mut(comment).filter(|n| **n > 0) {
            *count -= 1;
        } else {
            if !after.ends_with('\n') {
                after.push('\n');
            }
            after.push_str(comment);
            after.push('\n');
        }
    }
}

fn write_rules(
    root: &Path,
    changes: &mut Vec<Planned>,
    old: Option<&str>,
    rules: lines::Rules,
) -> Result<()> {
    let path = root.join(FASTIGNORE);
    let current = current(&path, changes)?;
    let start = old.or(current.as_deref()).unwrap_or_default();
    let text = rules
        .convert(root, start, old.is_some())
        .map_err(|why| project::refused(root, why))?;
    if old.is_some() && current.as_deref().is_some_and(|s| s != start && s != text) {
        return Err(project::taken(Path::new(FASTIGNORE)));
    }
    if old.is_some() || !text.is_empty() {
        replace(root, &path, current, text, changes);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
