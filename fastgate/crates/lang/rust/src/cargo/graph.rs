//! What a change reaches in one workspace: the targets and the packages to run.

mod part;

pub(super) use part::{Scoped, Selects};

use super::ChangedPath;
use super::dependencies::{Dependencies, Reach};
use crate::metadata::graph::{Metadata, Package};
use fastgate_diag::{Diagnostic, codes::select::DATA_READER_MISSING};
use fastgate_workspace::config::DataReaders;
use fastgate_workspace::select::{Reason, Why};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) struct Graph {
    inventory: Metadata,
    root_manifest: PathBuf,
    queried_root: bool,
    has_root_defaults: bool,
    reached: BTreeMap<PathBuf, Reach>,
    /// `None` when Cargo did not resolve the dependencies, so nobody knows all that a source reaches.
    sources: Option<part::Sources>,
}

impl Graph {
    pub(super) fn resolved(&self) -> bool {
        self.sources.is_some()
    }

    pub(super) fn new(
        inventory: Metadata,
        manifest: &Path,
        changes: &[ChangedPath<'_>],
        narrow: bool,
    ) -> Option<Self> {
        let mut inventory = inventory;
        normalize_paths(&mut inventory);
        let root_manifest = inventory.workspace_root.join("Cargo.toml");
        let dependencies = Dependencies::new(&inventory)?;
        // Tests need the consumers of each source separately. Only Clippy uses their union.
        let (sources, reached) = if narrow {
            let sources = inventory
                .resolve
                .as_ref()
                .map(|_| part::Sources::new(&dependencies, &inventory, changes));
            (sources, BTreeMap::new())
        } else {
            (None, dependencies.affected(&inventory, changes))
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
            sources,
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
                let reach = reaches(&self.reached, package)?;
                Some(reason(package, reach))
            })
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

    /// Errors for `data-readers` entries whose package or integration test is absent from this
    /// workspace.
    pub(super) fn missing(&self, readers: &DataReaders) -> Vec<Diagnostic> {
        let mut faults = Vec::new();
        for (_, entries) in readers.entries() {
            for reader in entries {
                let package = self.inventory.packages.iter().find(|package| {
                    self.inventory.workspace_members.contains(&package.id)
                        && package.name == reader.package
                });
                let Some(package) = package else {
                    let cause = format!("the workspace has no package `{}`", reader.package);
                    faults.push(
                        Diagnostic::error(&DATA_READER_MISSING, cause).at(reader.source.clone()),
                    );
                    continue;
                };
                if let Some(test) = &reader.test
                    && !package
                        .targets
                        .iter()
                        .any(|target| target.kind.as_slice() == ["test"] && target.name == *test)
                {
                    let cause = format!("the package `{}` has no test `{test}`", reader.package);
                    faults.push(
                        Diagnostic::error(&DATA_READER_MISSING, cause).at(reader.source.clone()),
                    );
                }
            }
        }
        faults
    }
}

fn reaches<'a>(reached: &'a BTreeMap<PathBuf, Reach>, package: &Package) -> Option<&'a Reach> {
    reached.get(package.manifest_path.parent()?)
}

pub(super) fn reason(package: &Package, reach: &Reach) -> Reason {
    let why = match &reach.reads {
        Some(pattern) => Why::CargoReader {
            from: reach.owner.clone(),
            package: package.name.clone(),
            pattern: pattern.clone(),
        },
        None => Why::CargoGraph {
            from: reach.owner.clone(),
            package: package.name.clone(),
        },
    };
    Reason {
        path: Some(reach.changed.clone()),
        why,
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
        // Resolved edges use the package IDs alone, even for a path dependency.
        if inventory.resolve.is_none() {
            for dependency in &mut package.dependencies {
                if let Some(path) = &mut dependency.path {
                    canonicalize(path);
                }
            }
        }
        for target in &mut package.targets {
            canonicalize(&mut target.src_path);
        }
    }
}
