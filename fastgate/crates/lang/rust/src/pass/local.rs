//! The local packages a Rust target builds: the packages it tests and every package they reach
//! through a path dependency, read from one `cargo metadata --no-deps` answer. Registry and Git
//! packages are pinned by the lockfile, so only local packages need folders. A local package the
//! answer cannot follow, or one the lockfile holds and no manifest places, is an error.

use crate::metadata::graph::{Metadata, Package, Target};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const DEPENDENCY_TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

/// The workspace's members, by resolved folder. One look at a target resolves them once.
pub(super) type Members<'a> = BTreeMap<PathBuf, &'a Package>;

/// Adds to `folders` the folder of each package the target tests and of each local package they
/// depend on. `manifest` is the target's resolved manifest and `specs` its `packages`.
pub(super) fn packages(
    metadata: &Metadata,
    members: &Members<'_>,
    manifest: &Path,
    specs: &[String],
    folders: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let workspace = super::canonical(&metadata.workspace_root)?;
    let mut outside = BTreeMap::new();
    patches(&workspace, &mut outside)?;
    let mut pending = selected(metadata, members, &workspace, manifest, specs)?;
    let mut seen = BTreeSet::new();
    while let Some(package) = pending.pop() {
        if !seen.insert(package.id.as_str()) {
            continue;
        }
        folders.insert(folder(package)?);
        for dependency in &package.dependencies {
            let Some(path) = &dependency.path else {
                continue;
            };
            let at = super::canonical(path)?;
            match members.get(&at) {
                Some(member) => pending.push(member),
                None => {
                    outside.insert(at, dependency.name.clone());
                }
            }
        }
    }
    for at in outside.keys() {
        leaf(at)?;
        folders.insert(at.clone());
    }
    // Each local folder places one package, however many manifests name it.
    let mut placed: BTreeMap<PathBuf, &str> = members
        .iter()
        .map(|(at, package)| (at.clone(), package.name.as_str()))
        .collect();
    placed.extend(outside.iter().map(|(at, name)| (at.clone(), name.as_str())));
    for dependency in metadata.packages.iter().flat_map(|p| &p.dependencies) {
        if let Some(path) = &dependency.path {
            placed.insert(super::canonical(path)?, dependency.name.as_str());
        }
    }
    let names: Vec<&str> = placed.into_values().collect();
    locked(&workspace.join("Cargo.lock"), &names)
}

/// The build targets of the group's packages `specs`, which decide the test harnesses a call's kind
/// flags select in each package. No flag selects a build script, so another member's is left out.
pub(super) fn group_targets(
    metadata: &Metadata,
    members: &Members<'_>,
    manifest: &Path,
    specs: &[String],
) -> Result<String, String> {
    let workspace = super::canonical(&metadata.workspace_root)?;
    let packages = selected(metadata, members, &workspace, manifest, specs)?;
    Ok(lines(packages, |target| {
        target.kind.iter().all(|kind| kind != "custom-build")
    }))
}

/// The build targets of the members in `folders`, and which other folders there hold a build
/// script. Cargo finds most of them by file name, so a file that Git ignores, and that the
/// folder's list lacks, can still add or replace one.
pub(super) fn build_targets(members: &Members<'_>, folders: &BTreeSet<PathBuf>) -> String {
    let outside = folders
        .iter()
        .filter(|folder| !members.contains_key(*folder))
        .map(|folder| folder.join("build.rs"))
        .filter(|script| script.is_file())
        .map(|script| script.display().to_string());
    let mut found: Vec<String> = outside.collect();
    let inside = members
        .iter()
        .filter(|(folder, _)| folders.contains(*folder))
        .map(|(_, package)| *package);
    found.push(lines(inside, |_| true));
    found.join("\n")
}

/// One sorted line per build target to `keep`, `package target kinds`.
fn lines<'a>(
    packages: impl IntoIterator<Item = &'a Package>,
    keep: impl Fn(&Target) -> bool,
) -> String {
    let mut lines: Vec<String> = packages
        .into_iter()
        .flat_map(|package| package.targets.iter().map(move |target| (package, target)))
        .filter(|(_, target)| keep(target))
        .map(|(package, target)| {
            format!("{} {} {}", package.name, target.name, target.kind.join(","))
        })
        .collect();
    lines.sort();
    lines.join("\n")
}

/// The workspace's members, by folder.
pub(super) fn members(metadata: &Metadata) -> Result<Members<'_>, String> {
    let mut members = BTreeMap::new();
    for package in &metadata.packages {
        if metadata.workspace_members.contains(&package.id) {
            members.insert(folder(package)?, package);
        }
    }
    if members.is_empty() {
        return Err("Cargo metadata named no workspace member".into());
    }
    Ok(members)
}

/// The packages the target tests: those its specs name exactly, the default members of a root
/// manifest, or the package of a member manifest. A spec this cannot match exactly takes every
/// member, which keys more than the target reads, never less.
fn selected<'a>(
    metadata: &Metadata,
    members: &Members<'a>,
    workspace: &Path,
    manifest: &Path,
    specs: &[String],
) -> Result<Vec<&'a Package>, String> {
    let all: Vec<&Package> = members.values().copied().collect();
    if !specs.is_empty() {
        let named: Option<Vec<_>> = specs
            .iter()
            .map(|spec| {
                let mut matches = all.iter().filter(|p| &p.name == spec);
                match (matches.next(), matches.next()) {
                    (Some(package), None) => Some(*package),
                    _ => None,
                }
            })
            .collect();
        return Ok(named.unwrap_or(all));
    }
    if manifest == workspace.join("Cargo.toml") {
        let defaults: Vec<_> = all
            .iter()
            .copied()
            .filter(|p| metadata.workspace_default_members.contains(&p.id))
            .collect();
        return Ok(if defaults.is_empty() { all } else { defaults });
    }
    let folder = manifest.parent().unwrap_or(manifest);
    members
        .get(folder)
        .map(|package| vec![*package])
        .ok_or_else(|| format!("{} is not a member of its workspace", manifest.display()))
}

/// The local folders the workspace's `[patch]` tables put in place of a dependency. `[replace]`
/// is refused, because this does not follow it.
fn patches(workspace: &Path, outside: &mut BTreeMap<PathBuf, String>) -> Result<(), String> {
    let manifest = workspace.join("Cargo.toml");
    let doc = crate::inputs::document(&manifest)?
        .ok_or_else(|| format!("{} is missing", manifest.display()))?;
    if doc.get("replace").is_some() {
        return Err("the workspace uses [replace], which the key does not follow".into());
    }
    let tables = doc.get("patch").and_then(toml::Value::as_table);
    for (name, entry) in tables
        .into_iter()
        .flatten()
        .filter_map(|(_, t)| t.as_table())
        .flatten()
    {
        let Some(path) = entry.get("path").and_then(toml::Value::as_str) else {
            continue;
        };
        let package = entry.get("package").and_then(toml::Value::as_str);
        let at = super::canonical(&workspace.join(path))?;
        outside.insert(at, package.unwrap_or(name).to_owned());
    }
    Ok(())
}

/// A local package outside the workspace must reach no other local package, because Cargo's
/// answer does not list its dependencies.
fn leaf(folder: &Path) -> Result<(), String> {
    let manifest = folder.join("Cargo.toml");
    let doc = crate::inputs::document(&manifest)?
        .ok_or_else(|| format!("{} is missing", manifest.display()))?;
    let platforms = doc.get("target").and_then(toml::Value::as_table);
    let scopes = std::iter::once(&doc).chain(platforms.into_iter().flat_map(|t| t.values()));
    let reaches_local = scopes
        .flat_map(|scope| DEPENDENCY_TABLES.iter().filter_map(|name| scope.get(name)))
        .filter_map(toml::Value::as_table)
        .flat_map(|table| table.values())
        .any(|entry| entry.get("path").is_some() || entry.get("workspace").is_some());
    if reaches_local {
        return Err(format!(
            "{} is outside the workspace and depends on another local package",
            manifest.display()
        ));
    }
    Ok(())
}

/// Every package the lockfile holds with no source is local, so its name must be one a manifest
/// places, as many times as the lockfile holds it.
fn locked(lockfile: &Path, placed: &[&str]) -> Result<(), String> {
    let doc = crate::inputs::document(lockfile)?
        .ok_or_else(|| format!("{} is missing", lockfile.display()))?;
    let mut places: BTreeMap<&str, usize> = BTreeMap::new();
    for name in placed {
        *places.entry(name).or_default() += 1;
    }
    let entries = doc.get("package").and_then(toml::Value::as_array);
    let mut local: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in entries.into_iter().flatten() {
        if entry.get("source").is_some() {
            continue;
        }
        let name = entry
            .get("name")
            .and_then(toml::Value::as_str)
            .ok_or("a Cargo.lock package has no name")?;
        *local.entry(name).or_default() += 1;
    }
    match local
        .iter()
        .find(|(name, count)| places.get(*name).copied().unwrap_or(0) < **count)
    {
        Some((name, _)) => Err(format!(
            "Cargo.lock holds a local package `{name}` that no manifest the key reads places"
        )),
        None => Ok(()),
    }
}

fn folder(package: &Package) -> Result<PathBuf, String> {
    let manifest = super::canonical(&package.manifest_path)?;
    manifest
        .parent()
        .map(Path::to_owned)
        .ok_or_else(|| format!("{} has no folder", manifest.display()))
}
