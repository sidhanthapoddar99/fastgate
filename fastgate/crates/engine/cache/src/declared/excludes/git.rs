//! Git does the ignore matching. Keep its collapsed directory boundaries for pruning.

use super::refusal;
use crate::Unkeyable;
use fastgate_workspace::config::FastIgnore;
use fastgate_workspace::config::project::ProjectFile;
use fastgate_workspace::git::Repo;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(in crate::declared) type Entries = Arc<BTreeMap<PathBuf, bool>>;

#[derive(Clone)]
pub(in crate::declared) struct GitIgnored<'a> {
    pub(super) entries: Entries,
    pub(super) rules: &'a FastIgnore,
}

impl<'a> GitIgnored<'a> {
    pub(in crate::declared) fn entries(repo: &Repo) -> Result<Entries, Unkeyable> {
        let mut entries: BTreeMap<_, _> = repo
            .ignored_candidates()
            .map_err(|_| refusal("Git could not enumerate ignored inputs"))?
            .into_iter()
            .map(|entry| {
                (
                    PathBuf::from(entry.trim_end_matches('/')),
                    entry.ends_with('/'),
                )
            })
            .collect();
        // Git can also print an untracked parent of an ignored entry when `--directory`
        // collapses its listing. Only the actual ignore boundary may hide that child.
        let mut aggregates = Vec::new();
        for (path, next) in entries.keys().zip(entries.keys().skip(1)) {
            if entries[path] && !path.as_os_str().is_empty() && next.starts_with(path) {
                let text = path.to_str().expect("Git paths were decoded as UTF-8");
                if !repo
                    .ignores(text)
                    .map_err(|_| refusal("Git could not verify a collapsed ignore boundary"))?
                {
                    aggregates.push(path.clone());
                }
            }
        }
        for path in aggregates {
            entries.remove(&path);
        }
        Ok(Arc::new(entries))
    }

    pub(super) fn new(entries: Entries, rules: &'a FastIgnore) -> Self {
        Self { entries, rules }
    }

    pub(super) fn boundary(&self, path: &Path) -> Option<(&Path, bool)> {
        path.ancestors().find_map(|ancestor| {
            let (entry, &directory) = self.entries.get_key_value(ancestor)?;
            (directory || ancestor == path).then_some((entry.as_path(), directory))
        })
    }

    pub(super) fn skip(&self, path: &Path, directory: bool) -> bool {
        self.boundary(path).is_some() && super::stays_ignored(self.rules, path, directory)
    }

    pub(super) fn skips_boundary(&self, path: &Path, directory: bool) -> bool {
        self.boundary(path).is_some() && !self.rules.keeps(path, directory)
    }
}

pub(in crate::declared) fn enabled_for(project: &ProjectFile, unit: &str) -> bool {
    project
        .target
        .get(unit)
        .and_then(|target| target.value.git_ignore.as_ref())
        .unwrap_or(&project.cache.git_ignore)
        .value
}
