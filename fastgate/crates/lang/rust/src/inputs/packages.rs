//! Find Clippy's package roots and local path dependencies before starting Cargo.

use super::{Documents, regular, relative};
use fastgate_workspace::check::Unit;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const DEPENDENCIES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

pub(super) fn watch(
    unit: &Unit,
    root: &Path,
    files: &[String],
    watched: &mut BTreeSet<PathBuf>,
) -> Result<BTreeSet<PathBuf>, String> {
    let cwd = unit.cwd(root);
    let start = cwd.join("Cargo.toml");
    let mut manifests = BTreeSet::new();
    let mut documents = Documents::default();
    let workspace = workspace(&start, &mut documents, &mut manifests)?;
    let workspace = workspace.unwrap_or_else(|| start.clone());
    let workspace_dir = workspace.parent().expect("manifest belongs to a folder");
    let doc = documents.get(&workspace)?;
    let doc = doc.ok_or("missing Cargo workspace manifest")?;
    let mut pending = selected(
        (unit, root),
        (&start, &workspace),
        &doc,
        files,
        &mut documents,
    )?;
    let additions = super::cargo::additions(&cwd, workspace_dir, watched)?;
    watched.extend(manifests);
    watched.extend([workspace.clone(), workspace.with_file_name("Cargo.lock")]);
    for folder in additions.clippy_dirs {
        clippy_config(&folder, watched)?;
    }
    pending.extend(additions.overrides);
    pending.extend(patches(workspace_dir, &doc)?);
    pending.extend(dependencies(workspace_dir, doc.get("replace"))?);
    let mut seen = BTreeSet::new();
    while let Some(path) = pending.pop() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let folder = path.parent().expect("manifest belongs to a folder");
        let doc = documents.get(&path)?;
        let doc = doc.ok_or_else(|| format!("missing Cargo manifest {}", path.display()))?;
        let workspace = workspace_document(&path, &mut documents, watched)?;
        let inherited = workspace.as_ref().and_then(|(dir, doc)| {
            Some((dir.as_path(), doc.get("workspace")?.get("dependencies")?))
        });
        clippy_config(folder, watched)?;
        add_dependencies(folder, &doc, inherited, &mut pending)?;
    }
    Ok(seen
        .into_iter()
        .map(|path| path.with_file_name(""))
        .collect())
}

fn selected(
    (unit, root): (&Unit, &Path),
    (start, workspace): (&Path, &Path),
    doc: &toml::Value,
    files: &[String],
    documents: &mut Documents,
) -> Result<Vec<PathBuf>, String> {
    let mut names = unit
        .args
        .iter()
        .filter_map(|arg| arg.strip_prefix("--package="))
        .collect::<BTreeSet<_>>();
    if start != workspace && names.is_empty() {
        return Ok(vec![start.to_owned()]);
    }
    let workspace_dir = workspace.parent().expect("manifest belongs to a folder");
    let mut pending: Vec<_> = workspace_members(root, workspace_dir, doc, files)?
        .into_iter()
        .collect();
    pending.push(workspace.to_owned());
    let exclusions = doc.get("workspace").and_then(|table| table.get("exclude"));
    let inherited = doc
        .get("workspace")
        .and_then(|table| table.get("dependencies"))
        .map(|entries| (workspace_dir, entries));
    let explicit = !names.is_empty();
    let mut seen = BTreeSet::new();
    let mut packages = Vec::new();
    while let Some(path) = pending.pop() {
        if !seen.insert(path.clone()) || excluded(workspace_dir, exclusions, &path)? {
            continue;
        }
        let Some(doc) = documents.get(&path)? else {
            continue;
        };
        if let Some(name) = doc
            .get("package")
            .and_then(|table| table.get("name"))
            .and_then(toml::Value::as_str)
        {
            if !explicit || names.remove(name) {
                packages.push(path.clone());
            }
            let folder = path.parent().expect("manifest belongs to a folder");
            let mut local = Vec::new();
            add_dependencies(folder, &doc, inherited, &mut local)?;
            pending.extend(
                local
                    .into_iter()
                    .filter(|path| path.starts_with(workspace_dir)),
            );
        }
    }
    if packages.is_empty() || !names.is_empty() {
        return Err("no configured Clippy package could be resolved".into());
    }
    Ok(packages)
}

fn workspace_members(
    root: &Path,
    folder: &Path,
    doc: &toml::Value,
    files: &[String],
) -> Result<BTreeSet<PathBuf>, String> {
    let mut members = BTreeSet::new();
    for member in doc
        .get("workspace")
        .and_then(|table| table.get("members"))
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
    {
        let member = member
            .as_str()
            .ok_or("Cargo workspace member is not a path")?;
        let path = relative(folder, member)?.join("Cargo.toml");
        if fastgate_workspace::check::paths::is_glob(member) {
            let matcher = fastgate_workspace::check::paths::glob(
                path.to_str().ok_or("workspace member is not UTF-8")?,
            )?;
            members.extend(
                files
                    .iter()
                    .filter(|file| Path::new(file).ends_with("Cargo.toml"))
                    .map(|file| root.join(file))
                    .filter(|manifest| matcher.is_match(manifest)),
            );
        } else {
            members.insert(path);
        }
    }
    Ok(members)
}

fn excluded(
    workspace: &Path,
    exclusions: Option<&toml::Value>,
    manifest: &Path,
) -> Result<bool, String> {
    let folder = manifest.parent().expect("manifest belongs to a folder");
    for entry in exclusions
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = entry
            .as_str()
            .ok_or("Cargo workspace exclude is not a path")?;
        let path = relative(workspace, name)?;
        if (fastgate_workspace::check::paths::is_glob(name)
            && fastgate_workspace::check::paths::glob(
                path.to_str().ok_or("workspace exclude is not UTF-8")?,
            )?
            .is_match(folder))
            || folder == path
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn workspace_document(
    path: &Path,
    documents: &mut Documents,
    watched: &mut BTreeSet<PathBuf>,
) -> Result<Option<(PathBuf, Rc<toml::Value>)>, String> {
    let Some(workspace) = workspace(path, documents, watched)? else {
        return Ok(None);
    };
    let doc = documents.get(&workspace)?;
    let doc = doc.ok_or("missing Cargo workspace manifest")?;
    let directory = workspace.with_file_name("");
    watched.insert(workspace);
    Ok(Some((directory, doc)))
}

/// The manifest of the workspace that the package at `path` belongs to. Cargo looks in every folder
/// above it, also outside the checkout.
pub(super) fn workspace(
    path: &Path,
    documents: &mut Documents,
    watched: &mut BTreeSet<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    watched.insert(path.to_owned());
    let Some(manifest) = documents.get(path)? else {
        return Ok(None);
    };
    if manifest.get("workspace").is_some() {
        return Ok(Some(path.to_owned()));
    }
    if let Some(explicit) = manifest
        .get("package")
        .and_then(|pkg| pkg.get("workspace"))
        .and_then(toml::Value::as_str)
    {
        let folder = path.parent().expect("manifest belongs to a folder");
        return Ok(Some(relative(folder, explicit)?.join("Cargo.toml")));
    }
    for parent in path.ancestors().skip(2) {
        let candidate = parent.join("Cargo.toml");
        watched.insert(candidate.clone());
        if let Some(doc) = documents.get(&candidate)?
            && let Some(workspace) = doc.get("workspace")
        {
            return Ok((!excluded(parent, workspace.get("exclude"), path)?).then_some(candidate));
        }
    }
    Ok(None)
}

fn add_dependencies(
    folder: &Path,
    doc: &toml::Value,
    inherited: Option<(&Path, &toml::Value)>,
    pending: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let tables = std::iter::once(doc).chain(
        doc.get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(|targets| targets.values()),
    );
    for dep in tables
        .flat_map(|table| DEPENDENCIES.iter().filter_map(|key| table.get(key)))
        .filter_map(toml::Value::as_table)
        .flatten()
    {
        let (name, value) = dep;
        if value.get("workspace").and_then(toml::Value::as_bool) == Some(true) {
            if let Some((dir, values)) = inherited {
                pending.extend(dependencies(dir, values.get(name))?);
            }
        } else {
            pending.extend(dependencies(folder, Some(value))?);
        }
    }
    Ok(())
}

/// The manifests that the `[patch]` tables of a manifest or a Cargo config put in place of others.
pub(super) fn patches(base: &Path, doc: &toml::Value) -> Result<Vec<PathBuf>, String> {
    let sources = doc.get("patch").and_then(toml::Value::as_table);
    dependencies(base, sources.into_iter().flat_map(|table| table.values()))
}

fn dependencies<'a>(
    dir: &Path,
    deps: impl IntoIterator<Item = &'a toml::Value>,
) -> Result<Vec<PathBuf>, String> {
    deps.into_iter()
        .flat_map(|value| {
            value.get("path").into_iter().chain(
                value
                    .as_table()
                    .into_iter()
                    .flat_map(|table| table.values().filter_map(|value| value.get("path"))),
            )
        })
        .map(|path| {
            let name = path
                .as_str()
                .ok_or("Cargo dependency path is not a string")?;
            Ok(relative(dir, name)?.join("Cargo.toml"))
        })
        .collect()
}

fn clippy_config(start: &Path, watched: &mut BTreeSet<PathBuf>) -> Result<(), String> {
    for dir in start.ancestors() {
        let candidates = [dir.join(".clippy.toml"), dir.join("clippy.toml")];
        watched.extend(candidates.iter().cloned());
        if regular(&candidates[0])? || regular(&candidates[1])? {
            break;
        }
    }
    Ok(())
}
