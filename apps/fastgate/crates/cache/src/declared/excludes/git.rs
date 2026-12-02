//! Git does the ignore matching. Keep its collapsed directory boundaries for pruning.

use super::refusal;
use crate::Unkeyable;
use fastgate_config::project::ProjectFile;
use fastgate_git::Repo;
use fastgate_select::{Pattern, matcher::PatternSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

type Entries = Arc<BTreeMap<PathBuf, bool>>;

#[derive(Clone)]
pub(in crate::declared) struct GitIgnored {
    pub(super) entries: Entries,
    include: GlobScope,
    exclude: BTreeSet<String>,
}

impl GitIgnored {
    pub(super) fn load(
        repo: &Repo,
        project: &ProjectFile,
        units: &BTreeSet<&str>,
    ) -> Result<Self, Unkeyable> {
        Self::new(Self::entries(repo)?, project, units)
    }

    pub(super) fn entries(repo: &Repo) -> Result<Entries, Unkeyable> {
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
        units: &BTreeSet<&str>,
    ) -> Result<Self, Unkeyable> {
        let values = project.cache.include_ignored.iter().chain(
            units
                .iter()
                .filter_map(|name| project.target.get(*name))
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
        Ok(Self {
            entries,
            include: GlobScope::new(&patterns)?,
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

pub(super) fn enabled_for(project: &ProjectFile, units: &BTreeSet<&str>) -> bool {
    // If one covered unit needs ignored bytes, include them in the common proof.
    units.iter().all(|name| {
        project
            .target
            .get(*name)
            .and_then(|target| target.value.git_ignore.as_ref())
            .unwrap_or(&project.cache.git_ignore)
            .value
    })
}

/// A matcher plus prefixes a directory walk has to reach to discover its matches.
#[derive(Clone)]
pub(in crate::declared) struct GlobScope {
    exact: PatternSet,
    prefixes: PatternSet,
    uncertain: Vec<PathBuf>,
}

impl GlobScope {
    pub(in crate::declared) fn new(patterns: &[Pattern]) -> Result<Self, Unkeyable> {
        let exact = compile(patterns)?;
        let mut prefixes = Vec::new();
        let mut uncertain = Vec::new();
        for pattern in patterns {
            if pattern.glob.rsplit('/').next() == Some("**") {
                prefixes.push(pattern.clone());
            }
            for (end, _) in pattern.glob.match_indices('/') {
                let prefix = Pattern {
                    glob: pattern.glob[..end].into(),
                    source: pattern.source.clone(),
                };
                if compile(std::slice::from_ref(&prefix)).is_err() {
                    // A slash may occur inside a brace alternative or an escaped component.
                    // Keep its literal starting directory when a prefix cannot stand alone.
                    uncertain.push(PathBuf::from(start(&pattern.glob)));
                    break;
                }
                prefixes.push(prefix);
            }
        }
        Ok(Self {
            exact,
            prefixes: compile(&prefixes)?,
            uncertain,
        })
    }

    pub(super) fn includes(&self, path: &Path) -> bool {
        path.ancestors().any(|ancestor| self.matches(ancestor))
    }

    pub(in crate::declared) fn matches(&self, path: &Path) -> bool {
        path.to_str().is_some_and(|text| self.exact.is_match(text))
    }

    pub(in crate::declared) fn can_contain(&self, directory: &Path) -> bool {
        directory
            .to_str()
            .is_some_and(|text| self.prefixes.is_match(text))
            || self
                .uncertain
                .iter()
                .any(|root| directory.starts_with(root) || root.starts_with(directory))
    }
}

pub(in crate::declared) fn start(glob: &str) -> &str {
    let end = glob.find(['*', '?', '[', '{', '\\']).unwrap_or(glob.len());
    glob[..end]
        .rsplit_once('/')
        .map_or("", |(prefix, _)| prefix)
}

fn compile(patterns: &[Pattern]) -> Result<PatternSet, Unkeyable> {
    PatternSet::new(patterns, "ignored input", &mut Vec::new())
        .ok_or_else(|| refusal("an ignored input glob could not be compiled"))
}
