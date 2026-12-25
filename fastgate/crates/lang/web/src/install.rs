//! The packages a project installed: its test tool, and the mark its package manager left. Nothing
//! here installs. The tool comes from the checkout alone, because no other worktree has what lies
//! above it. A test still loads packages from there, as Node looks in every folder above, so the
//! marks of those folders count.

use fastgate_base::fs::file::without_mark;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const MANIFEST: &str = "package.json";

/// A test tool in a `node_modules` folder.
pub(crate) struct Installed {
    /// The file that Node starts.
    pub script: PathBuf,
    pub version: String,
}

#[derive(Deserialize)]
struct Manifest {
    #[serde(default)]
    version: String,
    bin: Option<Bin>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Bin {
    One(String),
    Named(BTreeMap<String, String>),
}

/// `cwd` and each folder above it, up to the top of the checkout.
pub(crate) fn folders<'a>(root: &'a Path, cwd: &'a Path) -> impl Iterator<Item = &'a Path> {
    let top = fastgate_workspace::git::checkout_top(root).unwrap_or(root);
    cwd.ancestors().take_while(move |at| at.starts_with(top))
}

/// The tool `name` that Node finds from `cwd`, or what to do when there is none.
pub(crate) fn tool(root: &Path, cwd: &Path, name: &str, oldest: u32) -> Result<Installed, String> {
    for folder in folders(root, cwd) {
        let package = folder.join("node_modules").join(name);
        let Some(manifest) = manifest(&package)? else {
            continue;
        };
        let version = manifest.version;
        let major = version.split('.').next().and_then(|n| n.parse().ok());
        if major.is_none_or(|major: u32| major < oldest) {
            return Err(format!(
                "{name} {version} is too old for its runner, which needs {name} {oldest} or newer"
            ));
        }
        let script = match manifest.bin {
            Some(Bin::One(script)) => Some(script),
            Some(Bin::Named(mut scripts)) => scripts.remove(name),
            None => None,
        };
        let script = script.ok_or(format!("{} names no program", package.display()))?;
        return Ok(Installed {
            script: package.join(script),
            version,
        });
    }
    if folders(root, cwd).any(|at| at.join(".pnp.cjs").exists()) {
        return Err(format!(
            "the project keeps its packages in Yarn's `.pnp.cjs`, where fastgate cannot find \
             {name}. Set `nodeLinker: node-modules` for Yarn, or write your own command under \
             `custom`"
        ));
    }
    let install = installer(root, cwd);
    Err(format!(
        "{name} is not installed in {}. Run `{install}`",
        cwd.display()
    ))
}

/// The install command of the package manager whose lockfile is nearest.
fn installer(root: &Path, cwd: &Path) -> &'static str {
    const LOCKFILES: [(&str, &str); 5] = [
        ("pnpm-lock.yaml", "pnpm install"),
        ("yarn.lock", "yarn install"),
        ("bun.lock", "bun install"),
        ("bun.lockb", "bun install"),
        ("package-lock.json", "npm install"),
    ];
    folders(root, cwd)
        .find_map(|at| LOCKFILES.iter().find(|(file, _)| at.join(file).exists()))
        .map_or("npm install", |(_, command)| command)
}

fn manifest(package: &Path) -> Result<Option<Manifest>, String> {
    let Some(bytes) = manifest_bytes(package)? else {
        return Ok(None);
    };
    serde_json::from_slice(without_mark(&bytes))
        .map(Some)
        .map_err(|why| unread(package, &why))
}

fn manifest_bytes(package: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(package.join(MANIFEST)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(unread(package, &e)),
    }
}

fn unread(package: &Path, why: &dyn std::fmt::Display) -> String {
    format!(
        "{} could not be read: {why}",
        package.join(MANIFEST).display()
    )
}

/// What tells one state of a `node_modules` folder from another.
pub(crate) enum Mark {
    /// The file its package manager rewrites with each install.
    File(PathBuf),
    /// The name and version of each package, where the package manager leaves no such file.
    Packages(BTreeSet<String>),
}

/// The mark of each `node_modules` folder that the target's packages come from. One above the
/// checkout that holds the same install as one inside adds nothing, so a worktree that lies in the
/// main checkout keeps the passes of it.
pub(crate) fn marks(root: &Path, cwd: &Path) -> Result<Vec<Mark>, String> {
    let mut found = Vec::new();
    for at in folders(root, cwd) {
        found.extend(mark(&at.join("node_modules"))?);
    }
    let inside = folders(root, cwd).count();
    let mut known: BTreeSet<Vec<u8>> = found.iter().filter_map(Mark::bytes).collect();
    for at in cwd.ancestors().skip(inside) {
        let above = mark(&at.join("node_modules"))?;
        found.extend(above.filter(|mark| mark.bytes().is_none_or(|bytes| known.insert(bytes))));
    }
    Ok(found)
}

impl Mark {
    /// What the package manager wrote in the file.
    fn bytes(&self) -> Option<Vec<u8>> {
        match self {
            Self::File(path) => std::fs::read(path).ok(),
            Self::Packages(_) => None,
        }
    }
}

/// The mark of the `node_modules` folder at `at`, `None` when there is none.
fn mark(at: &Path) -> Result<Option<Mark>, String> {
    // pnpm's `.modules.yaml` is left out: it holds the time of the last cleanup, so no two
    // checkouts ever have the same one.
    const FILES: [&str; 4] = [
        ".pnpm/lock.yaml",
        ".package-lock.json",
        ".yarn-state.yml",
        ".yarn-integrity",
    ];
    if !at.is_dir() {
        return Ok(None);
    }
    let mut files = FILES.iter().map(|name| at.join(name));
    match files.find(|file| file.is_file()) {
        Some(file) => Ok(Some(Mark::File(file))),
        None => packages(at).map(|names| Some(Mark::Packages(names))),
    }
}

fn packages(modules: &Path) -> Result<BTreeSet<String>, String> {
    let mut found = BTreeSet::new();
    for (name, path) in entries(modules)? {
        match name.as_bytes() {
            // Bun's isolated installs name each package and its version in this folder.
            b".bun" => found.extend(entries(&path)?.into_iter().map(|(name, _)| name)),
            [b'.', ..] => {}
            [b'@', ..] => {
                for (own, path) in entries(&path)? {
                    found.extend(versioned(&format!("{name}/{own}"), &path)?);
                }
            }
            _ => found.extend(versioned(&name, &path)?),
        }
    }
    Ok(found)
}

/// The package and the version its manifest gives, or the digest of the manifest when it gives none
/// that can be read. A broken package is often a test's own, and must not stop the target.
fn versioned(name: &str, package: &Path) -> Result<Option<String>, String> {
    Ok(manifest_bytes(package)?.map(|bytes| {
        let read = serde_json::from_slice::<serde_json::Value>(without_mark(&bytes));
        match read.ok().as_ref().and_then(|read| read["version"].as_str()) {
            Some(version) => format!("{name}@{version}"),
            None => {
                let digest = fastgate_base::hex::encode(Sha256::digest(&bytes));
                format!("{name}#{digest}")
            }
        }
    }))
}

fn entries(folder: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let unread = |e: std::io::Error| format!("{} could not be read: {e}", folder.display());
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(unread)? {
        let entry = entry.map_err(unread)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        found.push((name, entry.path()));
    }
    Ok(found)
}

#[cfg(test)]
pub(crate) mod tests;
