//! Package ownership and reverse dependency reach from Cargo's declarations.

use super::{
    ChangedPath, cargo_settings_dir,
    metadata::{Inventory, Package},
};
use fastgate_select::{Reason, Why};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

pub(super) struct Graph {
    inventory: Inventory,
    root_manifest: PathBuf,
    queried_root: bool,
    has_root_defaults: bool,
    reached: BTreeMap<PathBuf, Reach>,
}

#[derive(Clone)]
struct Reach {
    changed: String,
    owner: Option<String>,
}

impl Graph {
    pub(super) fn new(
        inventory: Inventory,
        manifest: &Path,
        changes: &[ChangedPath<'_>],
    ) -> Option<Self> {
        let root_manifest = inventory.workspace_root.join("Cargo.toml");
        let members: BTreeSet<_> = inventory.packages.iter().map(|p| p.id.clone()).collect();
        if members.is_empty()
            || members.len() != inventory.packages.len()
            || members != inventory.workspace_members
            || inventory
                .packages
                .iter()
                .any(|p| !p.manifest_path.is_absolute())
        {
            return None;
        }
        let reached = Dependencies::new(&inventory)?.affected(&inventory, changes);
        let queried_root = manifest == root_manifest;
        let has_root_defaults = queried_root
            && !inventory.workspace_default_members.is_empty()
            && inventory.workspace_default_members.is_subset(&members);
        Some(Self {
            inventory,
            queried_root,
            has_root_defaults,
            root_manifest,
            reached,
        })
    }

    pub(super) fn contains(&self, manifest: &Path) -> bool {
        manifest == self.root_manifest
            || self
                .inventory
                .packages
                .iter()
                .any(|p| p.manifest_path == manifest)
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
            .filter(|package| self.selected(package, manifest, specs, workspace))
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

    fn selected(
        &self,
        package: &Package,
        manifest: &Path,
        specs: &[String],
        workspace: bool,
    ) -> bool {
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

#[derive(Default)]
struct Dependencies<'a> {
    owners: BTreeMap<&'a Path, &'a str>,
    consumers: BTreeMap<&'a Path, Vec<&'a Path>>,
    entry_points: BTreeMap<&'a Path, Vec<&'a Path>>,
}

impl<'a> Dependencies<'a> {
    fn new(inventory: &'a Inventory) -> Option<Self> {
        let members: BTreeMap<_, _> = inventory
            .packages
            .iter()
            .map(|package| Some((package.name.as_str(), package.manifest_path.parent()?)))
            .collect::<Option<_>>()?;
        let mut graph = Self::default();
        for package in &inventory.packages {
            let dir = members[package.name.as_str()];
            graph.owners.insert(dir, &package.name);
            for dep in &package.dependencies {
                // A registry dependency can be patched to a workspace member of the same name.
                if let Some(path) = dep
                    .path
                    .as_deref()
                    .or_else(|| members.get(dep.name.as_str()).copied())
                {
                    graph.owners.entry(path).or_insert(&dep.name);
                    graph.consumers.entry(path).or_default().push(dir);
                }
            }
            for target in &package.targets {
                graph
                    .entry_points
                    .entry(&target.src_path)
                    .or_default()
                    .push(dir);
            }
        }
        Some(graph)
    }

    fn affected(
        &self,
        inventory: &Inventory,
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
            if shared_input(root, &path.absolute, owner.is_some()) {
                for package in &inventory.packages {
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
