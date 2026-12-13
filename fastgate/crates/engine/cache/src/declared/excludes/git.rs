//! Git does the ignore matching. Keep its collapsed directory boundaries for pruning.

use super::refusal;
use crate::Unkeyable;
use crate::globs::{GlobScope, compile};
use fastgate_workspace::config::project::ProjectFile;
use fastgate_workspace::git::Repo;
use fastgate_workspace::select::{Pattern, matcher::PatternSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(in crate::declared) type Entries = Arc<BTreeMap<PathBuf, bool>>;

#[derive(Clone)]
pub(in crate::declared) struct GitIgnored {
    pub(super) entries: Entries,
    include: GlobScope,
    include_trees: PatternSet,
    exclude: BTreeSet<String>,
}

impl GitIgnored {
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

    pub(super) fn new(
        entries: Entries,
        project: &ProjectFile,
        unit: &str,
    ) -> Result<Self, Unkeyable> {
        let values = project.cache.include_ignored.iter().chain(
            project
                .target
                .get(unit)
                .into_iter()
                .flat_map(|target| &target.value.include_ignored),
        );
        let patterns = values
            .filter_map(|value| {
                Some(Pattern {
                    glob: value.value.trim_end_matches('/').into(),
                    source: value.source.location(&value.key)?,
                })
            })
            .collect::<Vec<_>>();
        let trees = patterns
            .iter()
            .filter_map(|pattern| {
                Some(Pattern {
                    glob: pattern.glob.strip_suffix("/**")?.to_owned(),
                    source: pattern.source.clone(),
                })
            })
            .collect::<Vec<_>>();
        Ok(Self {
            entries,
            include: GlobScope::new(&patterns)?,
            include_trees: compile(&trees)?,
            exclude: project
                .cache
                .exclude
                .iter()
                .map(|name| name.value.clone())
                .collect(),
        })
    }

    pub(super) fn boundary(&self, path: &Path) -> Option<(&Path, bool)> {
        path.ancestors().find_map(|ancestor| {
            let (entry, &directory) = self.entries.get_key_value(ancestor)?;
            (directory || ancestor == path).then_some((entry.as_path(), directory))
        })
    }

    pub(super) fn skip(&self, path: &Path, may_be_directory: bool) -> bool {
        let Some((boundary, directory)) = self.boundary(path) else {
            return false;
        };
        if directory
            && boundary
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| self.exclude.contains(name))
        {
            return true;
        }
        !(self.include.includes(path) || may_be_directory && self.include.can_contain(path))
    }

    pub(super) fn skips_boundary(&self, path: &Path, directory: bool) -> bool {
        self.excludes_directory(path)
            || self.skip(path, false)
                && (!directory
                    || !path.ancestors().any(|ancestor| {
                        ancestor
                            .to_str()
                            .is_some_and(|text| self.include_trees.is_match(text))
                    }))
    }

    pub(super) fn excludes_directory(&self, path: &Path) -> bool {
        !self.exclude.is_empty()
            && self.boundary(path).is_some_and(|(boundary, _)| {
                path.ancestors()
                    .take_while(|ancestor| ancestor.starts_with(boundary))
                    .any(|ancestor| {
                        ancestor
                            .file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| self.exclude.contains(name))
                    })
            })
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
