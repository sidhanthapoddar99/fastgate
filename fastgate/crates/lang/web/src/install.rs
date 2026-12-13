//! The packages a project installed: its test tool, and the mark its package manager left. Nothing
//! here installs, and nothing above the checkout counts, because no other worktree has it.

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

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
    let top = (root.ancestors().find(|at| at.join(".git").exists())).unwrap_or(root);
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
             {name}. Set `nodeLinker: node-modules` for Yarn, or use `runner = \"command\"`"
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
    let path = package.join("package.json");
    let unread = |why: String| format!("{} could not be read: {why}", path.display());
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| unread(e.to_string())),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(unread(e.to_string())),
    }
}

/// What tells one state of a `node_modules` folder from another.
pub(crate) enum Mark {
    /// The file its package manager rewrites with each install.
    File(PathBuf),
    /// The name and version of each package, where the package manager leaves no such file.
    Packages(BTreeSet<String>),
}

/// The mark of each `node_modules` folder that the target's packages come from.
pub(crate) fn marks(root: &Path, cwd: &Path) -> Result<Vec<Mark>, String> {
    // pnpm's `.modules.yaml` is left out: it holds the time of the last cleanup, so no two
    // checkouts ever have the same one.
    const FILES: [&str; 4] = [
        ".pnpm/lock.yaml",
        ".package-lock.json",
        ".yarn-state.yml",
        ".yarn-integrity",
    ];
    folders(root, cwd)
        .map(|at| at.join("node_modules"))
        .filter(|at| at.is_dir())
        .map(|at| {
            let file = FILES
                .iter()
                .map(|name| at.join(name))
                .find(|at| at.is_file());
            file.map_or_else(
                || packages(&at).map(Mark::Packages),
                |at| Ok(Mark::File(at)),
            )
        })
        .collect()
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

fn versioned(name: &str, package: &Path) -> Result<Option<String>, String> {
    Ok(manifest(package)?.map(|manifest| format!("{name}@{}", manifest.version)))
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
