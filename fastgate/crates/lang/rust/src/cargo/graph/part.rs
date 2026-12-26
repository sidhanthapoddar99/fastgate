//! The part of a target that a change reaches: those of its packages that Cargo builds with a
//! changed source.

use super::super::ChangedPath;
use super::super::dependencies::{DataStop, Dependencies, Integration};
use super::{Graph, matches_spec, reason};
use crate::metadata::graph::{Metadata, Package};
use fastgate_workspace::config::{DataReaders, RustScope};
use fastgate_workspace::select::{Reason, Why};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The narrowed scope of one Rust target and any reasons explaining it (or why every package runs).
#[derive(Default)]
pub(in crate::cargo) struct Scoped {
    pub(in crate::cargo) scope: Option<RustScope>,
    pub(in crate::cargo) reasons: Vec<Reason>,
}

impl Scoped {
    pub(in crate::cargo) fn every(path: &str, because: &'static str) -> Self {
        Self {
            scope: None,
            reasons: vec![Reason {
                path: Some(path.to_owned()),
                why: Why::CargoEvery { because },
            }],
        }
    }
}

impl From<Option<RustScope>> for Scoped {
    fn from(scope: Option<RustScope>) -> Self {
        Self {
            scope,
            reasons: Vec::new(),
        }
    }
}

/// What a target selects, and which changed files count for it.
#[derive(Clone, Copy)]
pub(in crate::cargo) struct Selects<'a> {
    pub(in crate::cargo) manifest: &'a Path,
    /// As the target spells them. None leaves the choice to Cargo.
    pub(in crate::cargo) packages: &'a [String],
    pub(in crate::cargo) counts: &'a dyn Fn(&str) -> bool,
}

/// The changed sources, as Cargo's resolved graph places them.
pub(super) struct Sources {
    files: Vec<Source>,
    /// The folders of all that Cargo builds with the package of a folder, that one included.
    built_with: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
}

struct Source {
    name: String,
    /// The folders of the packages that it belongs to. None for a file that Cargo does not know.
    packages: Vec<PathBuf>,
    integration: Option<Integration>,
}

impl Sources {
    pub(super) fn new(
        dependencies: &Dependencies<'_>,
        inventory: &Metadata,
        changes: &[ChangedPath<'_>],
    ) -> Self {
        let mut built_with = BTreeMap::new();
        let files = changes.iter().map(|change| {
            let packages = dependencies.packages_of(&change.absolute);
            for folder in &packages {
                built_with
                    .entry(folder.to_path_buf())
                    .or_insert_with(|| dependencies.built_with(folder));
            }
            Source {
                name: change.name.to_owned(),
                packages: packages.into_iter().map(Path::to_path_buf).collect(),
                integration: dependencies.integration(inventory, &change.absolute),
            }
        });
        Self {
            files: files.collect(),
            built_with,
        }
    }

    /// The folders among `members` of the packages that `source` reaches.
    fn reach<'m>(&self, source: &Source, members: &[Member<'m>]) -> BTreeSet<&'m Path> {
        let built: Vec<_> = source
            .packages
            .iter()
            .filter_map(|folder| self.built_with.get(folder))
            .collect();
        let folders = members.iter().map(|member| member.folder);
        folders
            .filter(|folder| built.iter().any(|built| built.contains(*folder)))
            .collect()
    }
}

/// One package of a target, as the target spells it.
struct Member<'g> {
    package: &'g Package,
    folder: &'g Path,
    spec: &'g str,
}

impl Graph {
    /// The packages that the changed sources reach, of those that the target selects, or the one
    /// integration test that is all that changed.
    pub(in crate::cargo) fn scope(&self, target: Selects<'_>) -> Option<RustScope> {
        let members = self.members(target)?;
        let (sources, reached) = self.changed(target, &members)?;
        if let [source] = sources.as_slice()
            && let Some(integration) = &source.integration
        {
            let mut members = members.iter();
            let member = members.find(|member| member.package.id == integration.package)?;
            return Some(RustScope::Integration {
                package: member.spec.to_owned(),
                test: integration.test.clone(),
            });
        }
        part(target, &members, |member| reached.contains(member.folder))
    }

    /// The same for a change that also holds `data` files whose readers `readers` promises.
    pub(in crate::cargo) fn scope_with_data(
        &self,
        target: Selects<'_>,
        data: &[ChangedPath<'_>],
        readers: &DataReaders,
    ) -> Scoped {
        let Some(members) = self.members(target) else {
            return Scoped::default();
        };
        let Some((_, rs_reached)) = self.changed(target, &members) else {
            return Scoped::default();
        };
        let Some(dependencies) = Dependencies::new(&self.inventory) else {
            return Scoped::default();
        };
        let data_reached = match dependencies.readers(&self.inventory, data, readers) {
            Ok(reached) => reached,
            Err(DataStop::Unmatched(path)) => {
                return Scoped::every(path, "no `data-readers` glob matches it");
            }
            Err(DataStop::Stray(stray)) => {
                return Scoped::every(stray, "no Cargo package holds it, so it can reach them all");
            }
        };
        let reasons = members
            .iter()
            .filter(|member| !rs_reached.contains(member.folder))
            .filter_map(|member| {
                let reach = data_reached.get(member.folder)?;
                Some(reason(member.package, reach))
            })
            .collect();
        let scope = part(target, &members, |member| {
            rs_reached.contains(member.folder) || data_reached.contains_key(member.folder)
        });
        Scoped { scope, reasons }
    }

    /// The packages of the `known` scope and those that `names` names, as Cargo calls them. `None`,
    /// which is the whole target, when it does not select one of them.
    pub(in crate::cargo) fn scope_with_packages(
        &self,
        target: Selects<'_>,
        known: Option<&RustScope>,
        names: &BTreeSet<String>,
    ) -> Option<RustScope> {
        let members = self.members(target)?;
        let all: BTreeSet<_> = members.iter().map(|it| it.package.name.as_str()).collect();
        if !names.iter().all(|name| all.contains(name.as_str())) {
            return None;
        }
        let known = known.map_or(&[][..], RustScope::packages);
        part(target, &members, |member| {
            names.contains(&member.package.name) || known.iter().any(|spec| spec == member.spec)
        })
    }
    /// Each package that the target selects. `None` when only Cargo can say which they are.
    fn members<'g>(&'g self, target: Selects<'g>) -> Option<Vec<Member<'g>>> {
        let member = |package: &'g Package, spec: &'g str| {
            let folder = package.manifest_path.parent()?;
            let member = self.inventory.workspace_members.contains(&package.id);
            member.then_some(Member {
                package,
                folder,
                spec,
            })
        };
        let packages = &self.inventory.packages;
        if target.packages.is_empty() {
            if target.manifest == self.root_manifest && !self.has_root_defaults {
                return None;
            }
            let chosen = packages.iter();
            let chosen = chosen.filter(|it| self.configured(it, target.manifest, &[], false));
            let mut members: Vec<_> = chosen
                .map(|package| member(package, &package.name))
                .collect::<Option<_>>()?;
            members.sort_by_key(|member| member.spec);
            return Some(members);
        }
        // Cargo takes patterns and URLs too, and only Cargo can say what one of those names.
        let named = target.packages.iter().map(|spec| {
            let mut named = packages.iter().filter(|it| matches_spec(it, spec));
            let package = named.next().filter(|_| named.next().is_none())?;
            member(package, spec)
        });
        named.collect()
    }

    /// The changed sources that reach one of `members`, and the folders of those that they reach.
    /// `None` when a source that counts for the target reaches none of them: the project says that
    /// the target reads that file, and Cargo does not know which package does.
    fn changed<'g>(
        &'g self,
        target: Selects<'_>,
        members: &[Member<'g>],
    ) -> Option<(Vec<&'g Source>, BTreeSet<&'g Path>)> {
        let sources = self.sources.as_ref()?;
        let (mut found, mut reached) = (Vec::new(), BTreeSet::new());
        for source in &sources.files {
            let reach = sources.reach(source, members);
            if !reach.is_empty() {
                found.push(source);
                reached.extend(reach);
            } else if (target.counts)(&source.name) {
                return None;
            }
        }
        Some((found, reached))
    }
}

/// Those of `members` that `runs` takes, or `None` for the whole target: when it takes none, which
/// no list of packages can say, and when it takes each one of the target's own list.
fn part(
    target: Selects<'_>,
    members: &[Member<'_>],
    runs: impl Fn(&Member<'_>) -> bool,
) -> Option<RustScope> {
    let chosen: Vec<&str> = members
        .iter()
        .filter(|member| runs(member))
        .map(|member| member.spec)
        .collect();
    let whole = !target.packages.is_empty() && chosen.len() == members.len();
    let packages = || chosen.iter().map(|spec| (*spec).to_owned()).collect();
    (!chosen.is_empty() && !whole).then(|| RustScope::Packages(packages()))
}

#[cfg(test)]
mod tests;
