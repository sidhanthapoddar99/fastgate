//! Filtering unowned paths against the settings that each check's language reads.

use super::{Listed, Place, Searched, alike};
use crate::language::{Language, Languages};
use crate::verdict_cache::behind::Look;
use fastgate_workspace::config::Loaded;
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

/// `paths` without those that a test tool of the project takes its settings from, and without those
/// that such settings name. All paths are from the project's folder. `fallback` builds a checkout
/// look only when `look` is absent and a tool-backed check still needs to resolve referenced files.
pub fn no_settings<'p>(
    languages: &Languages<'_>,
    loaded: &Loaded,
    paths: Vec<&'p str>,
    look: Option<&Look>,
    fallback: impl FnOnce() -> Look,
) -> Vec<&'p str> {
    if paths.is_empty() {
        return paths;
    }
    let groups = setting_groups(languages, loaded);
    let candidates = setting_candidates(&groups, &paths);
    let places: Vec<_> = groups
        .into_iter()
        .filter(|(_, lang, has_tool)| {
            *has_tool
                || candidates
                    .iter()
                    .any(|&i| lang.setting(file_name(paths[i])).is_some())
        })
        .filter_map(|(target, _, _)| Place::of(languages, (loaded, ""), target))
        .collect();
    let paths = drop_taken(&places, paths, &candidates);
    let with_tool: Vec<_> = places.iter().filter(|place| place.has_tool()).collect();
    if paths.is_empty() || with_tool.is_empty() {
        return paths;
    }
    let owned;
    let look = match look {
        Some(look) => look,
        None => {
            owned = fallback();
            &owned
        }
    };
    drop_counted(&with_tool, &Searched::of(look.checkout()), paths)
}

fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn setting_groups<'a>(
    languages: &Languages<'a>,
    loaded: &'a Loaded,
) -> Vec<(&'a str, &'a dyn Language, bool)> {
    let mut asked = HashSet::new();
    loaded
        .config
        .runs
        .iter()
        .filter_map(|(target, run)| {
            let new = asked.insert(alike(loaded, (target, run))?);
            let lang = new.then(|| languages.of(run))??;
            Some((target.as_str(), lang, run.kind.suite().is_some()))
        })
        .collect()
}

fn setting_candidates(groups: &[(&str, &dyn Language, bool)], paths: &[&str]) -> Vec<usize> {
    let mut seen_langs = Vec::<&dyn Language>::new();
    for &(_, lang, _) in groups {
        if !seen_langs.iter().any(|&kept| std::ptr::addr_eq(kept, lang)) {
            seen_langs.push(lang);
        }
    }
    paths
        .iter()
        .enumerate()
        .filter_map(|(i, path)| {
            let name = file_name(path);
            seen_langs
                .iter()
                .any(|lang| lang.setting(name).is_some())
                .then_some(i)
        })
        .collect()
}

fn drop_taken<'p>(places: &[Place<'_>], paths: Vec<&'p str>, candidates: &[usize]) -> Vec<&'p str> {
    if candidates.is_empty() {
        return paths;
    }
    let mut keep = vec![true; paths.len()];
    for &i in candidates {
        if places.iter().any(|place| place.takes(paths[i])) {
            keep[i] = false;
        }
    }
    paths
        .into_iter()
        .zip(keep)
        .filter_map(|(path, kept)| kept.then_some(path))
        .collect()
}

fn drop_counted<'p>(
    with_tool: &[&Place<'_>],
    files: &Searched<'_>,
    paths: Vec<&'p str>,
) -> Vec<&'p str> {
    let whole: Vec<PathBuf> = paths.iter().map(|path| files.root().join(path)).collect();
    let mut keep = vec![true; paths.len()];
    for place in with_tool {
        let counted = place.counted(files, &BTreeSet::new());
        for (i, path) in whole.iter().enumerate() {
            if keep[i] && counted.contains(path) {
                keep[i] = false;
            }
        }
        if !keep.iter().any(|&k| k) {
            return Vec::new();
        }
    }
    paths
        .into_iter()
        .zip(keep)
        .filter_map(|(path, kept)| kept.then_some(path))
        .collect()
}
