//! Ownership and filtering for project-relative paths with `/` separators.
//!
//! `[boundary.<name>]` declares `paths` and optional `uses`. Every target names exactly one
//! boundary. A setting on the target overrides the boundary's setting, which overrides the
//! general tables. Boundary `test-paths` supplies the runner's `paths` independently of ownership.
//!
//! Use [Owners] for raw membership and [Scope] for the files that affect a target. Each boundary
//! in a target's dependency graph applies its own [Filter]. Project and boundary ignores add
//! to the built-in list, which leaves a file Git tracks out only when it is a doc. An include
//! from either level wins inside that boundary's paths.
//! A file in overlapping boundaries counts if any applicable boundary keeps it.

mod filter;
mod ignored;
pub use filter::{Filter, Scope};
pub use ignored::{Tracking, default_ignored, default_ignored_as, is_code, is_doc};

use crate::config::project::{BoundaryDef, ProjectFile};
use crate::select::Compiled;
use crate::select::matcher::project_glob;
use globset::{GlobSet, GlobSetBuilder};
use std::collections::{BTreeMap, BTreeSet};

/// All globs of a target's boundary and its transitive dependencies. A diamond contributes each
/// boundary once. A name with no test target has no input paths.
pub fn paths(project: &ProjectFile, target: &str) -> Vec<String> {
    dependencies(project, target)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|boundary| &boundary.paths)
        .filter(|path| !path.value.starts_with('!'))
        .map(|path| path.value.clone())
        .collect()
}

/// The names of a target's boundary and of each boundary it uses, transitively, its own first. A
/// diamond names each once, and a target with no boundary has none.
pub fn lanes(project: &ProjectFile, target: &str) -> Vec<String> {
    let named = named_dependencies(project, target).unwrap_or_default();
    named.into_iter().map(|(name, _)| name.to_owned()).collect()
}

/// The boundaries beside [`lanes`] whose files count for the target, because its work is that of a
/// unit there too, or because a unit there `reaches` it.
pub fn beside<'a>(
    project: &'a ProjectFile,
    compiled: &'a Compiled,
    target: &str,
) -> BTreeMap<&'a str, &'a BoundaryDef> {
    let own = lanes(project, target);
    let names = compiled.boundaries(target).into_iter();
    let others = names.filter(|name| own.iter().all(|own| own != name));
    others
        .filter_map(|name| Some((name, &project.boundary.get(name)?.value)))
        .collect()
}

/// The plain `include` entries of the project and of each boundary whose files count for the target.
pub fn includes(project: &ProjectFile, compiled: &Compiled, target: &str) -> Vec<String> {
    let own = dependencies(project, target)
        .unwrap_or_default()
        .into_iter();
    let all = own.chain(beside(project, compiled, target).into_values());
    let all = project
        .include
        .iter()
        .chain(all.flat_map(|boundary| &boundary.include));
    let plain = all
        .map(|glob| &glob.value)
        .filter(|glob| !glob.starts_with('!'));
    plain.cloned().collect()
}

fn dependencies<'a>(
    project: &'a ProjectFile,
    target: &str,
) -> Result<Vec<&'a BoundaryDef>, String> {
    let named = named_dependencies(project, target)?;
    Ok(named.into_iter().map(|(_, boundary)| boundary).collect())
}

fn named_dependencies<'a>(
    project: &'a ProjectFile,
    target: &str,
) -> Result<Vec<(&'a str, &'a BoundaryDef)>, String> {
    let boundary = project
        .target
        .get(target)
        .and_then(|t| t.value.boundary.as_ref())
        .ok_or_else(|| format!("no boundary for target `{target}`"))?;
    let mut pending = vec![boundary.value.as_str()];
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    while let Some(name) = pending.pop() {
        if !seen.insert(name) {
            continue;
        }
        let (name, entry) = project
            .boundary
            .get_key_value(name)
            .ok_or_else(|| format!("no boundary `{name}`"))?;
        result.push((name.as_str(), &entry.value));
        pending.extend(entry.value.uses.iter().rev().map(|u| u.value.as_str()));
    }
    Ok(result)
}

/// The project's boundary globs compiled together for a walk over many files.
#[derive(Debug, Clone)]
pub struct Owners {
    set: GlobSet,
    names: Vec<String>,
    /// The `!` entries of each boundary's `paths`, which take a path back from that boundary.
    taken_back: GlobSet,
    back_names: Vec<String>,
}

impl Owners {
    pub fn new(project: &ProjectFile) -> Result<Self, String> {
        let (mut builder, mut back) = (GlobSetBuilder::new(), GlobSetBuilder::new());
        let (mut names, mut back_names) = (Vec::new(), Vec::new());
        for (name, boundary) in &project.boundary {
            for path in &boundary.value.paths {
                if let Some(taken) = path.value.strip_prefix('!') {
                    back.add(project_glob(taken)?);
                    back_names.push(name.clone());
                } else {
                    builder.add(project_glob(&path.value)?);
                    names.push(name.clone());
                }
            }
        }
        let set = builder.build().map_err(|why| why.to_string())?;
        let taken_back = back.build().map_err(|why| why.to_string())?;
        Ok(Self {
            set,
            names,
            taken_back,
            back_names,
        })
    }

    /// Whether at least one boundary covers a path, without allocating a list of names when no
    /// boundary takes a path back.
    pub fn owns(&self, path: &str) -> bool {
        match self.taken_back.is_empty() {
            true => self.set.is_match(path),
            false => !self.owners(path).is_empty(),
        }
    }

    /// All boundaries owning a path before ignore and include settings are applied.
    pub fn owners(&self, path: &str) -> Vec<String> {
        let mut names: Vec<_> = self
            .set
            .matches(path)
            .into_iter()
            .map(|i| self.names[i].clone())
            .collect();
        if !self.taken_back.is_empty() {
            let back = self.taken_back.matches(path);
            names.retain(|name| !back.iter().any(|&i| self.back_names[i] == *name));
        }
        names.sort_unstable();
        names.dedup();
        names
    }

    /// A directory is also covered by a glob that names its contents with `/**`.
    pub fn owners_of_dir(&self, path: &str) -> Vec<String> {
        let path = path.trim_end_matches('/');
        let mut names = self.owners(path);
        names.extend(self.owners(&format!("{path}/")));
        names.sort_unstable();
        names.dedup();
        names
    }
}

#[cfg(test)]
mod beside_tests;
#[cfg(test)]
mod docs_tests;
#[cfg(test)]
mod tests;
