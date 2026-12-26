//! What a JavaScript package manager wrote down about the packages it installed. A package that a
//! person edits inside its installed folder keeps the key: reading every installed file on every
//! run would cost more than it finds.

use super::observed;
use super::packages::{Packages, names};
use super::walk::Walk;
use crate::files::Stop;
use crate::files::seen::Look;
use crate::files::stamp::{refused, refused_outside};
use crate::outputs::cache_name;
use fastgate_base::fs::file::without_mark;
use std::collections::BTreeSet;

/// Files that npm, pnpm and Yarn leave in `node_modules`. pnpm's `.modules.yaml` is not one of
/// them, because it holds a time and the path of the machine's own store.
const MARKERS: &[&str] = &[
    ".package-lock.json",
    ".pnpm/lock.yaml",
    ".yarn-integrity",
    ".yarn-state.yml",
];
/// Folders in `node_modules` that hold the packages themselves or what a tool keeps for itself.
/// Any other name with a dot is code that a tool generated from the project's own files.
const KEPT: &[&str] = &[
    ".bin",
    ".bun",
    ".deno",
    ".ignored",
    ".pnpm",
    ".staging",
    ".store",
    ".tmp",
    ".vite-temp",
    ".vitest",
];
/// The one that pnpm puts beside a package and not in `node_modules` itself.
const GENERATED: &str = ".prisma";

/// The packages that Node finds in the `node_modules` at `path`, without those in `nearer`. Returns
/// the folders in it that hold generated code.
pub(super) fn installed(
    look: &Look,
    path: &str,
    nearer: &BTreeSet<String>,
    found: &mut Packages,
    declared: bool,
) -> Result<Vec<String>, Stop> {
    let own = packages(look, path)?;
    let own: Vec<_> = own
        .into_iter()
        .filter(|(name, _)| !nearer.contains(name))
        .collect();
    for (name, _) in own.iter().filter(|(_, link)| *link) {
        stays(look, &format!("{path}/{name}"))?;
    }
    if own.is_empty() && !nearer.is_empty() {
        return Ok(Vec::new());
    }
    let mut marked = false;
    for marker in MARKERS {
        marked |= found.bytes(look, format!("{path}/{marker}"))?;
    }
    if !marked {
        for (name, _) in &own {
            found.name(format!("{path}/{name}"));
            let manifest = format!("{path}/{name}/package.json");
            let recorded = found.file(look, manifest, |bytes| Ok((version(bytes), ())))?;
            if declared && recorded.is_none() {
                return Err(refused(
                    &format!("{path}/{name}"),
                    "has no package or dependency store record for this declared read",
                ));
            }
        }
        // Bun names the packages that other packages need only here.
        for package in names(look, &format!("{path}/.bun"))? {
            found.name(format!("{path}/.bun/{}", package.name));
        }
    }
    let dots = names(look, path)?.into_iter().map(|entry| entry.name);
    let dots = dots.filter(|name| generated(look, path, name));
    let mut found: Vec<String> = dots.map(|name| format!("{path}/{name}")).collect();
    let clients = clients(look, path)?.into_iter();
    let clients = clients.filter(|home| generated(look, home, GENERATED));
    found.extend(clients.map(|home| format!("{home}/{GENERATED}")));
    Ok(found)
}

/// Whether `name` in the `node_modules` at `path` is a folder of generated code.
fn generated(look: &Look, path: &str, name: &str) -> bool {
    let folder = || look.root.join(path).join(name).is_dir();
    name.starts_with('.') && !KEPT.contains(&name) && folder()
}

/// pnpm keeps each package, with what is generated beside it, in a folder of its own.
pub(super) fn clients(look: &Look, path: &str) -> Result<Vec<String>, Stop> {
    let packages = names(look, &format!("{path}/.pnpm"))?.into_iter();
    let clients = packages.filter(|package| package.name.starts_with("@prisma+client@"));
    let homes = clients.map(|package| format!("{path}/.pnpm/{}/node_modules", package.name));
    Ok(homes.collect())
}

/// Whether the key can tell that `name` is in `folder`, one of packages of either language or one
/// above it. A new file of [`MARKERS`] says of the same packages the same.
pub(super) fn counts(look: &Look, folder: &str, name: &str) -> bool {
    let shown = !name.starts_with('.') && name != "__pycache__";
    shown
        || match folder.rsplit('/').next() {
            Some("site-packages") => name != "__pycache__",
            Some("node_modules") if [".bun", ".pnpm"].contains(&name) => true,
            Some("node_modules") => !cache_name(name) && generated(look, folder, name),
            _ => false,
        }
}

/// Node looks for a package in every folder above the checkout too, where the main checkout of a
/// worktree often lies. What it finds there counts, but for the names that the checkout's own
/// folder has.
pub(super) fn above(look: &Look, walk: &mut Walk<'_>) -> Result<(), Stop> {
    let mut nearer = BTreeSet::new();
    nearer.extend(packages(look, "node_modules")?.into_iter().map(|own| own.0));
    let mut path = String::new();
    for folder in look.root.ancestors().skip(1) {
        path.push_str("../");
        if !folder.join("node_modules").is_dir() {
            continue;
        }
        let modules = format!("{path}node_modules");
        for generated in installed(look, &modules, &nearer, &mut walk.packages, false)? {
            walk.whole_folder(generated)?;
        }
        nearer.extend(packages(look, &modules)?.into_iter().map(|own| own.0));
    }
    Ok(())
}

/// Each package by its whole name, and whether its folder is a link.
fn packages(look: &Look, path: &str) -> Result<Vec<(String, bool)>, Stop> {
    let mut found = Vec::new();
    for entry in names(look, path)? {
        if entry.name.starts_with('@') {
            let scoped = names(look, &format!("{path}/{}", entry.name))?;
            let scoped = scoped.into_iter();
            found.extend(scoped.map(|own| (format!("{}/{}", entry.name, own.name), own.link)));
        } else if !entry.name.starts_with('.') {
            found.push((entry.name, entry.link));
        }
    }
    Ok(found)
}

/// A link to a package of the checkout leads to files that count, and one into a package store to
/// files that nobody edits. Any other one leads to code that changes unseen.
fn stays(look: &Look, path: &str) -> Result<(), Stop> {
    let real = match observed::resolved(look, path) {
        Ok(Some(real)) => real,
        Ok(None) => return Ok(()),
        Err(_) => return Err(refused(path, "is a link that cannot be followed")),
    };
    let store = real.iter().any(|name| name == "node_modules");
    if store || real.starts_with(&look.root) {
        return Ok(());
    }
    Err(refused_outside(path, "is a link to", &real))
}

/// The version that a manifest gives, or all of its bytes when it gives none that can be read. A
/// broken package is often a test's own, and must not cost the target its reuse.
fn version(manifest: &[u8]) -> Vec<u8> {
    let read = serde_json::from_slice::<serde_json::Value>(without_mark(manifest));
    match read.ok().as_ref().and_then(|read| read["version"].as_str()) {
        Some(version) => [b"version ", version.as_bytes()].concat(),
        None => [b"bytes ", manifest].concat(),
    }
}
