//! Discover the inputs checked before and after a native command.

use super::{Loose, has_loose_candidates, invoke, normalized, observed_configs, verify_configs};
use crate::inputs::{self, Paths};
use fastgate_workspace::check::Unit;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::OnceLock;

pub(super) struct WatchPaths {
    pub(super) names: BTreeSet<String>,
    pub(super) candidates: BTreeSet<String>,
    pub(super) configs: BTreeSet<String>,
}

impl WatchPaths {
    pub(super) fn of(
        unit: &Unit,
        root: &Path,
        paths: &Paths,
        project_files: &[String],
        loose: Option<Loose<'_>>,
    ) -> invoke::Result<Self> {
        let candidates = inputs::baseline::candidates(unit, root, paths)
            .map_err(|why| invoke::unreadable(unit, &why))?;
        Self::with_candidates(unit, root, paths, project_files, candidates, loose)
    }

    fn with_candidates(
        unit: &Unit,
        root: &Path,
        paths: &Paths,
        project_files: &[String],
        candidates: BTreeSet<String>,
        loose: Option<Loose<'_>>,
    ) -> invoke::Result<Self> {
        let whole = crate::language::of(unit.tool)
            .filter(|language| language.whole_inputs_known(unit.tool));
        let (configs, config_sources) = if let Some(language) = whole {
            let (configs, sources) = language
                .whole_inputs(unit, root, project_files)
                .map_err(|why| invoke::unreadable(unit, &why))?;
            verify_configs(unit, root, &configs)?;
            (configs, sources)
        } else {
            let sources = paths
                .tree
                .iter()
                .chain(&candidates)
                .cloned()
                .collect::<Vec<_>>();
            let config_inputs: Vec<String> = match loose {
                Some(loose) if has_loose_candidates(unit.tool) => sources
                    .iter()
                    .filter(|p| !loose.is_unlisted_unread(p))
                    .cloned()
                    .collect(),
                _ => sources.clone(),
            };
            (observed_configs(unit, root, &config_inputs)?, sources)
        };
        let names = config_sources
            .into_iter()
            .chain(paths.folders.iter().cloned())
            .chain(configs.iter().cloned())
            .collect();
        Ok(Self {
            names,
            candidates,
            configs,
        })
    }
}

/// One observation of the checkout. A walk of the whole checkout is shared by the units whose
/// tool takes it for its candidates, and what it saw of each file by every unit. Its units may
/// look on several threads at once.
pub struct PublicationInputs<'a> {
    root: &'a Path,
    files: &'a [String],
    loose: Option<Loose<'a>>,
    project_walk: OnceLock<Result<BTreeSet<String>, String>>,
    project_loose: OnceLock<HashSet<String>>,
    seen: inputs::Seen,
}

impl<'a> PublicationInputs<'a> {
    pub fn new(root: &'a Path, files: &'a [String]) -> Self {
        Self {
            root,
            files,
            loose: None,
            project_walk: OnceLock::new(),
            project_loose: OnceLock::new(),
            seen: inputs::Seen::default(),
        }
    }

    /// Ignore loose ignored candidates when resolving upward config watches for `Discovery::ProjectFile` units.
    pub fn with_loose(mut self, loose: Loose<'a>) -> Self {
        self.loose = Some(loose);
        self
    }

    /// The cached set of project-walk paths already known to be unlisted by Git, not in
    /// `configuration`, and matched by no compiled reader.
    pub fn into_loose(self) -> HashSet<String> {
        self.project_loose.into_inner().unwrap_or_default()
    }

    /// The names that `unit` rests on, and those among them that are its configs.
    pub fn watch(&self, unit: &Unit) -> invoke::Result<(BTreeSet<String>, BTreeSet<String>)> {
        let root = self.root;
        let unit = normalized(unit, root).map_err(|why| invoke::unreadable(unit, &why))?;
        let paths = inputs::paths_seen(&unit, root, self.files, &self.seen)
            .map_err(|why| invoke::unreadable(&unit, &why))?;
        let watch = if crate::tools::shares_project_walk(unit.tool) {
            let candidates = self.project_walk(&unit)?.clone();
            let loose = self.loose.map(|loose| {
                let cached = self.project_loose.get_or_init(|| {
                    candidates
                        .iter()
                        .filter(|p| loose.is_unlisted_unread(p))
                        .cloned()
                        .collect()
                });
                loose.with_cached(cached)
            });
            WatchPaths::with_candidates(&unit, root, &paths, self.files, candidates, loose)?
        } else {
            WatchPaths::of(&unit, root, &paths, self.files, self.loose)?
        };
        Ok((watch.names, watch.configs))
    }

    /// Those of `paths`, relative to the project, whose content the check of `unit` rests on: its
    /// configs, and each file of a kind that its tool opens. Of a tool that opens only the files
    /// that it is given, only what it watches counts, now or by `watched`, which holds the names of
    /// an earlier [`PublicationInputs::watch`], because a file may be gone since.
    pub fn rests_on<'p>(
        &self,
        unit: &Unit,
        paths: &[&'p str],
        watched: Option<&BTreeSet<String>>,
    ) -> invoke::Result<Vec<&'p str>> {
        let (watches, configs) = self.watch(unit)?;
        let watched = |path: &str| {
            watches.contains(path) || watched.is_some_and(|names| names.contains(path))
        };
        let reads = crate::tools::pass_reads(unit.tool).unwrap_or_default();
        // One without an ending is a tool whose kinds nobody knows.
        let given = reads.own_files || reads.every || reads.endings.is_empty();
        let rests = |path: &&&str| {
            let own = !given || watched(path);
            configs.contains(**path) || own && reads.opens(Path::new(path))
        };
        Ok(paths.iter().filter(rests).copied().collect())
    }

    fn project_walk(&self, unit: &Unit) -> invoke::Result<&BTreeSet<String>> {
        self.project_walk
            .get_or_init(|| inputs::baseline::project_candidates(self.root))
            .as_ref()
            .map_err(|why| invoke::unreadable(unit, why))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::check::Tool;

    #[test]
    fn typescript_units_share_discovery_only_within_one_observation() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        for folder in ["a", "b"] {
            std::fs::create_dir(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("source.ts"), "export {}\n").unwrap();
        }
        let before = PublicationInputs::new(root, &[]);
        let (watched, _) = before.watch(&typescript("a")).unwrap();
        assert!(watched.contains("a/source.ts"));
        assert!(watched.contains("b/source.ts"));

        std::fs::write(root.join("b/extra.ts"), "export {}\n").unwrap();
        let (stable, _) = before.watch(&typescript("b")).unwrap();
        assert!(stable.contains("b/source.ts"));
        assert!(!stable.contains("b/extra.ts"));

        let after = PublicationInputs::new(root, &[]);
        let (updated, _) = after.watch(&typescript("b")).unwrap();
        assert!(updated.contains("b/extra.ts"));
    }

    /// A file that no check opens may move beside the checks.
    #[test]
    fn a_unit_rests_on_what_it_watches_and_on_the_kinds_that_its_tool_opens() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        for name in ["app/a.py", "app/a.ts", "app/a.md", "lib/b.py"] {
            std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            std::fs::write(root.join(name), "\n").unwrap();
        }
        // The last one is gone since the checks ended.
        let files = ["app/a.py", "app/a.ts", "app/a.md", "lib/b.py", "app/c.py"];
        let gone = ["app/c.py".to_owned()].into();
        let listed = files[..4].iter().map(|&name| name.to_owned());
        let listed: Vec<_> = listed.collect();
        let look = PublicationInputs::new(root, &listed);
        let rests = |tool: Tool| {
            let given = (tool != Tool::Tsc).then(|| "app".to_owned());
            let paths = given.into_iter().collect();
            let unit = Unit {
                tool,
                paths,
                ..typescript("")
            };
            look.rests_on(&unit, &files, Some(&gone)).unwrap()
        };
        // Ruff opens only files of the folder that it is given. Mypy may import from anywhere.
        assert_eq!(rests(Tool::Ruff), ["app/a.py", "app/c.py"]);
        assert_eq!(rests(Tool::Mypy), ["app/a.py", "lib/b.py", "app/c.py"]);
        assert_eq!(rests(Tool::Oxlint), ["app/a.ts"]);
        assert_eq!(
            rests(Tool::Oxfmt),
            ["app/a.py", "app/a.ts", "app/a.md", "app/c.py"]
        );
        assert_eq!(rests(Tool::Tsc), ["app/a.ts"]);
    }

    fn typescript(root: &str) -> Unit {
        Unit {
            name: root.into(),
            tool: Tool::Tsc,
            root: root.into(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: "7.0.2".into(),
            project_file: None,
            args: Vec::new(),
            clippy: Default::default(),
            incremental: false,
        }
    }
}
