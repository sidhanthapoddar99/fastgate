//! Which package holds a file, and which packages are built from each package.

use super::{ChangedPath, cargo_settings_dir};
use crate::metadata::graph::Metadata;
use fastgate_workspace::config::{DataReaders, Reader};
use fastgate_workspace::select::Pattern;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(super) struct Reach {
    pub(super) changed: String,
    pub(super) owner: Option<String>,
    /// The `data-readers` glob that named this package, when it was reached through one.
    pub(super) reads: Option<Pattern>,
}

/// Why a changed data file cannot be narrowed to a subset of workspace packages.
pub(super) enum DataStop<'f> {
    /// No `data-readers` glob matched this file, so it counts for all tests.
    Unmatched(&'f str),
    /// No Cargo workspace package holds this file, so it can reach them all.
    Stray(&'f str),
}

pub(super) struct Integration {
    pub(super) package: String,
    pub(super) test: String,
}

#[derive(Default)]
pub(super) struct Dependencies<'a> {
    owners: BTreeMap<&'a Path, &'a str>,
    consumers: BTreeMap<&'a Path, Vec<&'a Path>>,
    entry_points: BTreeMap<&'a Path, Vec<&'a Path>>,
    package_roots: BTreeSet<&'a Path>,
}

/// Use the same package IDs to validate workspace membership and to connect dependencies.
fn package_paths(inventory: &Metadata) -> Option<BTreeMap<&str, &Path>> {
    let mut paths = BTreeMap::new();
    for package in &inventory.packages {
        let manifest = &package.manifest_path;
        let dir = manifest.parent()?;
        if !manifest.is_absolute() || paths.insert(package.id.as_str(), dir).is_some() {
            return None;
        }
    }
    let members = &inventory.workspace_members;
    (!members.is_empty() && members.iter().all(|id| paths.contains_key(id.as_str())))
        .then_some(paths)
}

impl<'a> Dependencies<'a> {
    pub(super) fn new(inventory: &'a Metadata) -> Option<Self> {
        let paths = package_paths(inventory)?;
        let mut graph = Self::default();
        for package in inventory
            .packages
            .iter()
            .filter(|package| package.source.is_none())
        {
            let dir = paths[package.id.as_str()];
            graph.owners.insert(dir, &package.name);
            graph.package_roots.insert(dir);
            for target in &package.targets {
                graph
                    .entry_points
                    .entry(&target.src_path)
                    .or_default()
                    .push(dir);
            }
        }
        if let Some(resolve) = &inventory.resolve {
            // Resolve names and edges by Cargo's package IDs, including renamed dependencies,
            // build/dev dependencies, and paths through non-workspace crates.
            let nodes: BTreeSet<_> = resolve.nodes.iter().map(|node| node.id.as_str()).collect();
            if !inventory
                .workspace_members
                .iter()
                .all(|id| nodes.contains(id.as_str()))
            {
                return None;
            }
            for node in &resolve.nodes {
                let dir = *paths.get(node.id.as_str())?;
                for dependency in &node.dependencies {
                    let path = *paths.get(dependency.as_str())?;
                    graph.consumers.entry(path).or_default().push(dir);
                }
            }
        } else {
            let workspace: BTreeMap<_, _> = inventory
                .packages
                .iter()
                .map(|package| (package.name.as_str(), paths[package.id.as_str()]))
                .collect();
            for package in &inventory.packages {
                let dir = paths[package.id.as_str()];
                for dep in &package.dependencies {
                    if let Some(path) = dep
                        .path
                        .as_deref()
                        .or_else(|| workspace.get(dep.name.as_str()).copied())
                    {
                        graph.owners.entry(path).or_insert(&dep.name);
                        graph.consumers.entry(path).or_default().push(dir);
                    }
                }
            }
        }
        Some(graph)
    }

    pub(super) fn maps(&self, path: &Path) -> bool {
        if !path.extension().is_some_and(|extension| extension == "rs") {
            return false;
        }
        self.entry_points.contains_key(path) || self.holder(path).is_some()
    }

    /// The folders of the packages that the source `path` belongs to: the one it is in, and each
    /// with a target that starts there. None for a file that Cargo knows nothing of.
    pub(super) fn packages_of(&self, path: &Path) -> BTreeSet<&'a Path> {
        if !self.maps(path) {
            return BTreeSet::new();
        }
        let mut around = path.ancestors();
        let owner = around.find_map(|dir| self.owners.get_key_value(dir));
        let starts_there = self.entry_points.get(path).into_iter().flatten();
        let owner = owner.map(|(dir, _)| *dir);
        owner.into_iter().chain(starts_there.copied()).collect()
    }

    /// The folders of all that Cargo builds with the package in `folder`, that one included.
    pub(super) fn built_with(&self, folder: &Path) -> BTreeSet<PathBuf> {
        let mut reached = BTreeMap::new();
        self.reach(folder, "", &mut reached);
        reached.into_keys().collect()
    }

    /// The folder of the package that `path` is in.
    fn holder(&self, path: &Path) -> Option<&'a Path> {
        // Stop at a nested Cargo package absent from the metadata rather than credit its
        // changes to the nearest workspace ancestor.
        path.ancestors()
            .skip(1)
            .find(|dir| self.package_roots.contains(dir) || dir.join("Cargo.toml").is_file())
            .and_then(|dir| self.package_roots.get(dir).copied())
    }

    /// The packages that changed `data` files reach through `readers`. Each file must match at
    /// least one glob in `readers` and lie inside a workspace package; otherwise every package
    /// runs. A file matching several globs gets the readers of all of them.
    pub(super) fn readers<'f>(
        &self,
        inventory: &Metadata,
        data: &'f [ChangedPath<'_>],
        readers: &DataReaders,
    ) -> Result<BTreeMap<PathBuf, Reach>, DataStop<'f>> {
        let mut reached = BTreeMap::new();
        let mut named = Vec::new();
        let globs = readers.globs();
        let entries: Vec<_> = readers.entries().collect();
        for file in data {
            let matched: Vec<_> = globs.iter().flat_map(|g| g.matching(file.name)).collect();
            if matched.is_empty() {
                return Err(DataStop::Unmatched(file.name));
            }
            let holder = self
                .holder(&file.absolute)
                .ok_or(DataStop::Stray(file.name))?;
            self.reach(holder, file.name, &mut reached);
            for (files, line_readers) in matched.into_iter().map(|i| entries[i]) {
                for reader in line_readers {
                    let folder = folder_of(inventory, reader).ok_or(DataStop::Stray(file.name))?;
                    if reader.test.is_none() {
                        self.reach(folder, file.name, &mut reached);
                    }
                    named.push((folder, file.name, holder, files));
                }
            }
        }
        apply_named(&self.owners, &mut reached, named);
        Ok(reached)
    }

    /// The integration test that starts in the source `path`, when nothing else does.
    pub(super) fn integration(&self, inventory: &Metadata, path: &Path) -> Option<Integration> {
        let [dir] = self.entry_points.get(path)?.as_slice() else {
            return None;
        };
        let package = inventory.packages.iter().find(|package| {
            inventory.workspace_members.contains(&package.id)
                && package.manifest_path.parent() == Some(*dir)
        })?;
        let target = package
            .targets
            .iter()
            .find(|target| target.src_path == path)?;
        if target.kind.as_slice() != ["test"] || !target.required_features.is_empty() {
            return None;
        }
        Some(Integration {
            package: package.id.clone(),
            test: target.name.clone(),
        })
    }

    pub(super) fn affected(
        &self,
        inventory: &Metadata,
        changes: &[ChangedPath<'_>],
    ) -> BTreeMap<PathBuf, Reach> {
        let mut reached = BTreeMap::new();
        let root = &inventory.workspace_root;
        for path in changes {
            let owner = path
                .absolute
                .ancestors()
                .find(|dir| self.owners.contains_key(dir));
            let entry_points = self
                .entry_points
                .get(path.absolute.as_path())
                .into_iter()
                .flatten()
                .copied();
            let unknown_source = path.absolute.starts_with(root)
                && path
                    .absolute
                    .extension()
                    .is_some_and(|extension| extension == "rs")
                && !self.maps(&path.absolute);
            if unknown_source || shared_input(root, &path.absolute, owner.is_some()) {
                for package in inventory
                    .packages
                    .iter()
                    .filter(|package| inventory.workspace_members.contains(&package.id))
                {
                    let dir = package.manifest_path.parent().expect("verified manifest");
                    reached.entry(dir.to_path_buf()).or_insert_with(|| Reach {
                        changed: path.name.to_owned(),
                        owner: None,
                        reads: None,
                    });
                }
            } else {
                for dir in owner.into_iter().chain(entry_points) {
                    self.reach(dir, path.name, &mut reached);
                }
            }
        }
        reached
    }

    fn reach(&self, start: &Path, changed: &str, reached: &mut BTreeMap<PathBuf, Reach>) {
        let mut pending = VecDeque::from([start]);
        while let Some(dir) = pending.pop_front() {
            let std::collections::btree_map::Entry::Vacant(slot) = reached.entry(dir.to_path_buf())
            else {
                continue;
            };
            slot.insert(Reach {
                changed: changed.to_owned(),
                owner: Some(self.owners[start].to_owned()),
                reads: None,
            });
            pending.extend(self.consumers.get(dir).into_iter().flatten().copied());
        }
    }
}

fn shared_input(root: &Path, path: &Path, owned: bool) -> bool {
    if path == root.join("Cargo.toml") || path == root.join("Cargo.lock") {
        return true;
    }
    if !owned && path.starts_with(root) && path.ends_with("Cargo.toml") {
        // A removed member's manifest can be absent from the current graph.
        return true;
    }
    cargo_settings_dir(path).is_some_and(|folder| root.starts_with(folder))
}

/// Applies explicit `data-readers` entries after transitive `reach` edges so named readers keep
/// their `CargoReader` reason unless they are the owning package itself.
fn apply_named<'a>(
    owners: &BTreeMap<&'a Path, &'a str>,
    reached: &mut BTreeMap<PathBuf, Reach>,
    named: Vec<(&'a Path, &str, &'a Path, &Pattern)>,
) {
    for (folder, changed, holder, files) in named {
        let reads = Reach {
            changed: changed.to_owned(),
            owner: Some(owners[holder].to_owned()),
            reads: Some(files.clone()),
        };
        let reach = reached
            .entry(folder.to_path_buf())
            .or_insert_with(|| reads.clone());
        if reach.owner.as_deref() == Some(owners[folder]) && folder != holder {
            *reach = reads;
        }
    }
}

fn folder_of<'m>(inventory: &'m Metadata, reader: &Reader) -> Option<&'m Path> {
    let package = inventory.packages.iter().find(|package| {
        inventory.workspace_members.contains(&package.id) && package.name == reader.package
    })?;
    package.manifest_path.parent()
}
