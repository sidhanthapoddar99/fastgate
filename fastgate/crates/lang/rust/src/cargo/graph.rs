//! What a change reaches in one workspace: the targets and the packages to run.

mod part;

pub(super) use part::{Scoped, Selects};

use super::ChangedPath;
use super::dependencies::{Dependencies, Reach, member};
use crate::metadata::graph::{Metadata, Package};
use fastgate_diag::{Diagnostic, codes::select::DATA_READER_MISSING};
use fastgate_reuse::table::{Section, Selector};
use fastgate_workspace::config::DataReaders;
use fastgate_workspace::select::{Reason, Why};
use std::collections::{BTreeMap, BTreeSet};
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
        let resolved = inventory.resolve.is_some();
        let sources = resolved.then(|| part::Sources::new(&dependencies, &inventory, changes));
        let reached = dependencies.affected(&inventory, changes);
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

    /// An error for each reader that names no member of the workspace, or no test of it.
    pub(super) fn missing(&self, readers: &DataReaders) -> Vec<Diagnostic> {
        let named = readers.entries().flat_map(|(_, readers)| readers);
        named
            .filter_map(|reader| {
                let cause = match (member(&self.inventory, reader), &reader.test) {
                    (None, _) => format!("the workspace has no package `{}`", reader.package),
                    (Some(package), Some(test)) if !has_test(package, test) => {
                        format!("the package `{}` has no test `{test}`", reader.package)
                    }
                    _ => return None,
                };
                let cause = format!("`data-readers` names a reader that is not there: {cause}");
                Some(Diagnostic::error(&DATA_READER_MISSING, cause).at(reader.source.clone()))
            })
            .collect()
    }

    /// For each entry of the reads table, in order, `None` when this workspace holds what it
    /// names, or why not: it has no such package, or the package has no such program.
    pub(super) fn holds(&self, section: &Section) -> Vec<Option<String>> {
        let verdict = |entry: &fastgate_reuse::table::Entry| {
            let name = entry.program.package()?;
            let mut packages = self.inventory.packages.iter();
            let found = packages.find(|package| {
                let local = package.source.is_none();
                package.name == name
                    && (local || self.inventory.workspace_members.contains(&package.id))
            });
            match found {
                None => Some(format!("the workspace has no package `{name}`")),
                Some(package) if !has_program(package, &entry.program) => Some(format!(
                    "the package `{name}` has no program `{}`",
                    entry.program
                )),
                Some(_) => None,
            }
        };
        section.entries().iter().map(verdict).collect()
    }

    /// Why each path package of this workspace needs an entry of its own in the reads table, by
    /// its name.
    pub(super) fn promises(&self) -> BTreeMap<String, &'static str> {
        let path_packages = self
            .inventory
            .packages
            .iter()
            .filter(|it| it.source.is_none());
        let folder = |package: &Package| {
            let manifest = fastgate_base::path::canonical(&package.manifest_path).ok()?;
            Some(manifest.parent()?.to_owned())
        };
        let folders = path_packages.filter_map(folder).collect();
        let local = crate::pass::local_packages(&self.inventory, &folders);
        crate::pass::promises(&local)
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

fn reaches<'a>(reached: &'a BTreeMap<PathBuf, Reach>, package: &Package) -> Option<&'a Reach> {
    reached.get(package.manifest_path.parent()?)
}

fn reason(package: &Package, reach: &Reach) -> Reason {
    let (from, package) = (reach.owner.clone(), package.name.clone());
    Reason {
        path: Some(reach.changed.clone()),
        why: match reach.reads.clone() {
            Some(pattern) => Why::CargoReader {
                from,
                package,
                pattern,
            },
            None => Why::CargoGraph { from, package },
        },
    }
}

/// Whether `package` builds the program that `selector` names, or any, for a whole package.
fn has_program(package: &Package, selector: &Selector) -> bool {
    let Selector::Program { program, .. } = selector else {
        return true;
    };
    let library = |kind: &String| {
        ["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"].contains(&kind.as_str())
    };
    let mut targets = package.targets.iter();
    match program.split_once('/') {
        None => targets.any(|target| target.kind.iter().any(library)),
        Some((kind, name)) => {
            targets.any(|target| target.name == name && target.kind.as_slice() == [kind])
        }
    }
}

fn has_test(package: &Package, test: &str) -> bool {
    let mut targets = package.targets.iter();
    targets.any(|target| target.name == test && target.kind.as_slice() == ["test"])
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
