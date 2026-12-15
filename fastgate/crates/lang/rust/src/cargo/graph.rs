//! What a change reaches in one workspace: the targets and the packages to run.

use super::ChangedPath;
use super::dependencies::{Dependencies, Integration, Reach, member};
use super::scope::every;
use crate::metadata::graph::{Metadata, Package};
use fastgate_diag::{Diagnostic, codes::select::DATA_READER_MISSING};
use fastgate_reuse::table::{Section, Selector};
use fastgate_workspace::config::{DataReaders, RustScope};
use fastgate_workspace::select::{Reason, Why};
use std::collections::{BTreeMap, BTreeSet};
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

/// What a target runs for a change, and why it runs more than Cargo's own graph asks for.
#[derive(Default)]
pub(super) struct Scoped {
    /// `None` for every package.
    pub(super) scope: Option<RustScope>,
    pub(super) reasons: Vec<Reason>,
}

impl From<Option<RustScope>> for Scoped {
    fn from(scope: Option<RustScope>) -> Self {
        Self {
            scope,
            reasons: Vec::new(),
        }
    }
}

impl Scoped {
    /// Every package, because of `path`.
    pub(super) fn every(path: &str, because: &'static str) -> Self {
        Self {
            scope: None,
            reasons: vec![every(path, because)],
        }
    }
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
                    reads: None,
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
                let reach = reaches(&self.reached, package)?;
                Some(reason(package, reach))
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
        packages(members.filter(|package| reaches(&self.reached, package).is_some()))
    }

    /// The same for a change that also holds `data` files, whose readers `readers` names.
    pub(super) fn scope_with_data(
        &self,
        manifest: &Path,
        data: &[ChangedPath<'_>],
        readers: &DataReaders,
    ) -> Scoped {
        if !self.precise || (manifest == self.root_manifest && !self.has_root_defaults) {
            return Scoped::default();
        }
        let Some(dependencies) = Dependencies::new(&self.inventory) else {
            return Scoped::default();
        };
        let data = match dependencies.readers(&self.inventory, data, readers) {
            Ok(data) => data,
            Err(stray) => {
                return Scoped::every(stray, "no Cargo package holds it, so it can reach them all");
            }
        };
        let members: Vec<_> = self
            .inventory
            .packages
            .iter()
            .filter(|package| self.configured(package, manifest, &[], false))
            .collect();
        let reasons = members
            .iter()
            .filter(|package| reaches(&self.reached, package).is_none())
            .filter_map(|package| Some(reason(package, reaches(&data, package)?)))
            .collect();
        let scope = packages(members.into_iter().filter(|package| {
            reaches(&self.reached, package).is_some() || reaches(&data, package).is_some()
        }));
        Scoped { scope, reasons }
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
    /// its name, and, when `doctests` run, why what they read cannot all be listed.
    pub(super) fn promises(
        &self,
        doctests: bool,
    ) -> (BTreeMap<String, &'static str>, Option<String>) {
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
        let unlisted = doctests.then(|| crate::pass::doctests::scan(&local).err());
        (crate::pass::promises(&local), unlisted.flatten())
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

fn packages<'a>(chosen: impl Iterator<Item = &'a Package>) -> Option<RustScope> {
    let names: BTreeSet<_> = chosen.map(|package| package.name.clone()).collect();
    (!names.is_empty()).then(|| RustScope::Packages(names.into_iter().collect()))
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
