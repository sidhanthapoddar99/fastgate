//! Observe the installed package tree of a Node/Bun launcher and its resolved dependencies.

use crate::run::launch::{InputPaths, invalid, utf8};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf};

const MAX_PACKAGE_FILES: usize = 20_000;
const MAX_MANIFEST: usize = 4 * 1024 * 1024;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Manifest {
    scripts: BTreeMap<String, serde::de::IgnoredAny>,
    dependencies: BTreeMap<String, serde::de::IgnoredAny>,
    optional_dependencies: BTreeMap<String, serde::de::IgnoredAny>,
    peer_dependencies: BTreeMap<String, serde::de::IgnoredAny>,
}

pub(crate) fn roots(
    roots: &mut crate::inputs::Roots,
    project: &Path,
    entry: &Path,
    physical: &Path,
) -> io::Result<()> {
    if in_node_modules(physical) {
        roots.dependency(project, physical)?;
    } else if in_node_modules(entry) && !physical.starts_with(project) {
        let package = crate::inputs::nearest_package(physical)?.ok_or_else(invalid)?;
        roots.tree(package.to_owned());
    }
    Ok(())
}

fn in_node_modules(path: &Path) -> bool {
    path.components()
        .any(|part| part.as_os_str() == "node_modules")
}

pub(crate) fn inputs(entry: &Path, paths: &mut InputPaths) -> io::Result<()> {
    let physical = fastgate_base::path::canonical(entry)?;
    if !in_node_modules(&physical) {
        return Ok(());
    }
    let package = crate::inputs::nearest_package(&physical)?.ok_or_else(invalid)?;
    let mut pending = vec![package.to_owned()];
    let mut visited = BTreeSet::new();
    while let Some(package) = pending.pop() {
        if !visited.insert(fastgate_base::path::canonical(&package)?) {
            continue;
        }
        collect_tree(&package, &mut paths.files, &mut paths.dirs)?;
        let manifest = manifest(&package.join("package.json"))?;
        bind_dependencies(&package, &manifest, &mut paths.missing, &mut pending)?;
    }
    Ok(())
}

fn manifest(path: &Path) -> io::Result<Manifest> {
    let path = fastgate_base::path::canonical(path)?;
    if fastgate_base::forbidden(&path) {
        return Err(invalid());
    }
    let bytes = fastgate_base::fs::regular::read(&path, MAX_MANIFEST)
        .map_err(|_| invalid())?
        .ok_or_else(invalid)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

fn bind_dependencies(
    package: &Path,
    manifest: &Manifest,
    missing: &mut BTreeSet<String>,
    pending: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let names: BTreeSet<_> = manifest
        .dependencies
        .keys()
        .chain(manifest.optional_dependencies.keys())
        .chain(manifest.peer_dependencies.keys())
        .collect();
    for name in names {
        let requested = Path::new(name);
        if requested.components().count() > 2
            || !requested
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return Err(invalid());
        }
        match resolve(package, requested, missing)? {
            Some(dependency) => pending.push(dependency),
            None if manifest.dependencies.contains_key(name)
                && !manifest.optional_dependencies.contains_key(name) =>
            {
                return Err(invalid());
            }
            None => (),
        }
    }
    Ok(())
}

fn resolve(
    package: &Path,
    name: &Path,
    missing: &mut BTreeSet<String>,
) -> io::Result<Option<PathBuf>> {
    for ancestor in package.ancestors() {
        if ancestor
            .file_name()
            .is_some_and(|name| name == "node_modules")
        {
            continue;
        }
        // One name at a time, so a scoped `@scope/name` is written with the platform's separator.
        let path = name
            .components()
            .fold(ancestor.join("node_modules"), |path, part| path.join(part));
        let manifest = path.join("package.json");
        match manifest.metadata() {
            Ok(meta) if meta.is_file() => return Ok(Some(path)),
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.insert(utf8(&manifest)?);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn collect_tree(
    package: &Path,
    files: &mut BTreeSet<String>,
    dirs: &mut BTreeSet<String>,
) -> io::Result<()> {
    let mut todo = vec![package.to_owned()];
    let mut seen = BTreeSet::new();
    while let Some(path) = todo.pop() {
        if files.len() + dirs.len() >= MAX_PACKAGE_FILES {
            return Err(invalid());
        }
        let meta = path.metadata()?;
        if meta.is_file() {
            files.insert(utf8(&path)?);
        } else if meta.is_dir() {
            dirs.insert(utf8(&path)?);
            if path.file_name().is_some_and(|name| name == "node_modules")
                || !seen.insert(fastgate_base::path::canonical(&path)?)
            {
                continue;
            }
            for entry in path.read_dir()? {
                todo.push(entry?.path());
            }
        } else {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(crate) fn bun_inputs(
    cwd: &Path,
    root: &Path,
    tool: &str,
    paths: &mut InputPaths,
) -> io::Result<()> {
    // Bun resolves a same-name project script or source before the installed binary.
    for dir in cwd.ancestors().take_while(|dir| dir.starts_with(root)) {
        let project = dir.join("package.json");
        if observe(&project, paths)?
            && !tool.contains('/')
            && manifest(&project)?.scripts.contains_key(tool)
        {
            return Err(invalid());
        }
        observe(&dir.join("bunfig.toml"), paths)?;
    }
    if !tool.contains('/') && observe(&cwd.join(tool), paths)? {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn lockfiles(cwd: &Path, root: &Path, paths: &mut InputPaths) -> io::Result<()> {
    for dir in cwd.ancestors().take_while(|dir| dir.starts_with(root)) {
        for name in [
            "bun.lock",
            "bun.lockb",
            "package-lock.json",
            "pnpm-lock.yaml",
            "yarn.lock",
            "uv.lock",
            ".mise.toml",
        ] {
            observe(&dir.join(name), paths)?;
        }
    }
    Ok(())
}

fn observe(path: &Path, paths: &mut InputPaths) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => {
            paths.files.insert(utf8(path)?);
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            paths.missing.insert(utf8(path)?);
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inputs::receipt::FileReceipt;

    #[test]
    fn a_bun_project_script_cannot_replace_the_observed_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut paths = InputPaths::default();
        bun_inputs(root, root, "oxlint", &mut paths).unwrap();
        let receipt = FileReceipt::take_paths(
            paths.files.iter().map(String::as_str),
            paths.dirs.iter().map(String::as_str),
            paths.missing.iter().map(String::as_str),
        )
        .unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"scripts":{"oxlint":"some-other-tool"}}"#,
        )
        .unwrap();
        assert!(receipt.verify().is_err());
        assert!(bun_inputs(root, root, "oxlint", &mut InputPaths::default()).is_err());
    }

    #[test]
    fn a_resolved_installed_payload_and_its_namespace_are_observed() {
        let tmp = tempfile::tempdir().unwrap();
        // Resolved, then joined one name at a time, so each path is written as the observed
        // inputs write a resolved one.
        let modules = fastgate_base::path::canonical(tmp.path())
            .unwrap()
            .join("node_modules");
        let app = modules.join("tool");
        let dependency = modules.join("@test").join("payload");
        for folder in [&app, &dependency] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(
            app.join("package.json"),
            r#"{"optionalDependencies":{"@test/payload":"1.0.0"}}"#,
        )
        .unwrap();
        std::fs::write(
            dependency.join("package.json"),
            r#"{"name":"@test/payload","version":"1.0.0"}"#,
        )
        .unwrap();
        let bin = app.join("tool");
        let payload = dependency.join("index.js");
        std::fs::write(&bin, "load @test/payload").unwrap();
        std::fs::write(&payload, "before").unwrap();
        let mut paths = InputPaths::default();
        inputs(&bin, &mut paths).unwrap();
        assert!(paths.files.contains(payload.to_str().unwrap()));
        let receipt = FileReceipt::take_paths(
            paths.files.iter().map(String::as_str),
            paths.dirs.iter().map(String::as_str),
            paths.missing.iter().map(String::as_str),
        )
        .unwrap();
        receipt.verify().unwrap();
        std::fs::write(&payload, "after").unwrap();
        assert!(receipt.verify().is_err());
    }
}
