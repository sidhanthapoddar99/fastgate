//! Package ownership and reverse dependency reach from Cargo's declarations.

use super::{ChangedPath, cargo_settings_dir};
use crate::metadata::graph::{Metadata, Package};
use fastgate_workspace::config::RustScope;
use fastgate_workspace::select::{Reason, Why};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

pub(super) struct Graph {
    inventory: Metadata,
    root_manifest: PathBuf,
    queried_root: bool,
    has_root_defaults: bool,
    reached: BTreeMap<PathBuf, Reach>,
    precise: bool,
    integration: Option<Integration>,
}

#[derive(Clone)]
struct Reach {
    changed: String,
    owner: Option<String>,
}

struct Integration {
    package: String,
    test: String,
}

impl Graph {
    pub(super) fn new(
        inventory: Metadata,
        manifest: &Path,
        changes: &[ChangedPath<'_>],
    ) -> Option<Self> {
        let mut inventory = inventory;
        normalize_paths(&mut inventory);
        let root_manifest = inventory.workspace_root.join("Cargo.toml");
        let members: BTreeSet<_> = inventory.packages.iter().map(|p| p.id.clone()).collect();
        if inventory.workspace_members.is_empty()
            || members.len() != inventory.packages.len()
            || !inventory.workspace_members.is_subset(&members)
            || inventory
                .packages
                .iter()
                .any(|p| !p.manifest_path.is_absolute())
        {
            return None;
        }
        let dependencies = Dependencies::new(&inventory)?;
        let precise = inventory.resolve.is_some()
            && changes.iter().all(|path| dependencies.maps(&path.absolute));
        let integration = precise
            .then(|| dependencies.integration(&inventory, changes))
            .flatten();
        let reached = if let Some(integration) = &integration {
            let package = inventory
                .packages
                .iter()
                .find(|p| p.id == integration.package)?;
            let dir = package.manifest_path.parent()?.to_path_buf();
            [(
                dir,
                Reach {
                    changed: changes[0].name.to_owned(),
                    owner: Some(package.name.clone()),
                },
            )]
            .into()
        } else {
            dependencies.affected(&inventory, changes)
        };
        let queried_root = manifest == root_manifest;
        let has_root_defaults = queried_root
            && !inventory.workspace_default_members.is_empty()
            && inventory
                .workspace_default_members
                .is_subset(&inventory.workspace_members);
        Some(Self {
            inventory,
            queried_root,
            has_root_defaults,
            root_manifest,
            reached,
            precise,
            integration,
        })
    }

    pub(super) fn contains(&self, manifest: &Path) -> bool {
        manifest == self.root_manifest
            || self.inventory.packages.iter().any(|p| {
                self.inventory.workspace_members.contains(&p.id) && p.manifest_path == manifest
            })
    }

    pub(super) fn needs_root_defaults(&self, manifest: &Path) -> bool {
        manifest == self.root_manifest && !self.queried_root
    }

    pub(super) fn reason(
        &self,
        manifest: &Path,
        specs: &[String],
        workspace: bool,
    ) -> Option<Reason> {
        self.inventory
            .packages
            .iter()
            .filter(|package| self.configured(package, manifest, specs, workspace))
            .find_map(|package| {
                let reach = self.reached.get(package.manifest_path.parent()?)?;
                Some(Reason {
                    path: Some(reach.changed.clone()),
                    why: Why::CargoGraph {
                        from: reach.owner.clone(),
                        package: package.name.clone(),
                    },
                })
            })
    }

    pub(super) fn scope(&self, manifest: &Path) -> Option<RustScope> {
        if !self.precise || (manifest == self.root_manifest && !self.has_root_defaults) {
            return None;
        }
        let members = self
            .inventory
            .packages
            .iter()
            .filter(|package| self.configured(package, manifest, &[], false));
        if let Some(integration) = &self.integration {
            let package = members.clone().find(|p| p.id == integration.package)?;
            return Some(RustScope::Integration {
                package: package.name.clone(),
                test: integration.test.clone(),
            });
        }
        let packages: BTreeSet<_> = members
            .filter(|package| {
                package
                    .manifest_path
                    .parent()
                    .is_some_and(|dir| self.reached.contains_key(dir))
            })
            .map(|package| package.name.clone())
            .collect();
        (!packages.is_empty()).then(|| RustScope::Packages(packages.into_iter().collect()))
    }

    fn configured(
        &self,
        package: &Package,
        manifest: &Path,
        specs: &[String],
        workspace: bool,
    ) -> bool {
        if !self.inventory.workspace_members.contains(&package.id) {
            return false;
        }
        if specs.is_empty() {
            return if manifest == self.root_manifest {
                workspace
                    || !self.has_root_defaults
                    || self
                        .inventory
                        .workspace_default_members
                        .contains(&package.id)
            } else {
                package.manifest_path == manifest
            };
        }
        specs.iter().any(|spec| {
            if self
                .inventory
                .packages
                .iter()
                .any(|p| matches_spec(p, spec))
            {
                matches_spec(package, spec)
            } else {
                // Cargo also accepts glob and URL forms. If we cannot interpret a spec,
                // any affected member is enough to add this target.
                true
            }
        })
    }
}

fn matches_spec(package: &Package, spec: &str) -> bool {
    spec == package.name
        || spec == package.id
        || spec.split_once('@') == Some((package.name.as_str(), package.version.as_str()))
}

fn normalize_paths(inventory: &mut Metadata) {
    fn canonicalize(path: &mut PathBuf) {
        if let Ok(normalized) = fastgate_base::path::canonical(&path) {
            *path = normalized;
        }
    }
    canonicalize(&mut inventory.workspace_root);
    for package in &mut inventory.packages {
        if package.source.is_some() {
            continue;
        }
        canonicalize(&mut package.manifest_path);
        for dependency in &mut package.dependencies {
            if let Some(path) = &mut dependency.path {
                canonicalize(path);
            }
        }
        for target in &mut package.targets {
            canonicalize(&mut target.src_path);
        }
    }
}

#[derive(Default)]
struct Dependencies<'a> {
    owners: BTreeMap<&'a Path, &'a str>,
    consumers: BTreeMap<&'a Path, Vec<&'a Path>>,
    entry_points: BTreeMap<&'a Path, Vec<&'a Path>>,
    package_roots: BTreeSet<&'a Path>,
}

impl<'a> Dependencies<'a> {
    fn new(inventory: &'a Metadata) -> Option<Self> {
        let paths: BTreeMap<_, _> = inventory
            .packages
            .iter()
            .map(|p| Some((p.id.as_str(), p.manifest_path.parent()?)))
            .collect::<Option<_>>()?;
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

    fn maps(&self, path: &Path) -> bool {
        if !path.extension().is_some_and(|extension| extension == "rs") {
            return false;
        }
        if self.entry_points.contains_key(path) {
            return true;
        }
        // Stop at a nested Cargo package absent from the metadata rather than credit its
        // changes to the nearest workspace ancestor.
        path.ancestors()
            .skip(1)
            .find(|dir| self.package_roots.contains(dir) || dir.join("Cargo.toml").is_file())
            .is_some_and(|dir| self.package_roots.contains(dir))
    }

    fn integration(
        &self,
        inventory: &Metadata,
        changes: &[ChangedPath<'_>],
    ) -> Option<Integration> {
        let [path] = changes else {
            return None;
        };
        let [dir] = self.entry_points.get(path.absolute.as_path())?.as_slice() else {
            return None;
        };
        let package = inventory.packages.iter().find(|package| {
            inventory.workspace_members.contains(&package.id)
                && package.manifest_path.parent() == Some(*dir)
        })?;
        let target = package
            .targets
            .iter()
            .find(|target| target.src_path == path.absolute)?;
        if target.kind.as_slice() != ["test"] || !target.required_features.is_empty() {
            return None;
        }
        Some(Integration {
            package: package.id.clone(),
            test: target.name.clone(),
        })
    }

    fn affected(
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
