//! Inspect and retire only artifacts whose format and ownership fastgate knows.

#[path = "disabled.rs"]
mod disabled;
#[path = "fs.rs"]
mod fs;
#[path = "passes.rs"]
mod passes;

pub(crate) use disabled::record_disable_locked;

use super::{LockMode, ORDINARY, Policy, Pruned, Status};
use fastgate_base::fs::{atomic, regular};
use fastgate_store::{Area, Home, MAX_PROJECT_ID_LEN, PROJECT_ID_FILE, ProjectId};
use fs::Folder;
use std::{collections::BTreeMap, io, path::Path};

pub(crate) fn write_ordinary(path: &Path, bytes: &[u8]) -> io::Result<()> {
    with_ordinary(path, LockMode::Shared, |path| {
        atomic::write_unflushed(path, bytes).map_err(io::Error::other)
    })?
}

pub(crate) fn with_ordinary<T>(
    path: &Path,
    mode: LockMode,
    update: impl FnOnce(&Path) -> T,
) -> io::Result<T> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let folder = Folder::open(folder)?.ok_or(io::ErrorKind::NotFound)?;
    if !folder.lock(mode)? {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    let path = folder.path().join(name);
    let _lock = folder.locked();
    Ok(update(&path))
}

/// Whether a prune only reports what it would retire or retires it.
#[derive(Clone, Copy)]
enum Mode {
    Preview,
    Apply,
}

impl Mode {
    fn applies(self) -> bool {
        matches!(self, Self::Apply)
    }
}

#[derive(Default)]
struct Dirs {
    cache: Option<Folder>,
    runs: Option<Folder>,
}

pub fn status(home: &Home, project: Option<&ProjectId>) -> io::Result<Vec<Status>> {
    projects(home, project)?
        .into_iter()
        .map(|(id, dirs)| {
            let (pass_bytes, trace_bytes) = passes::sizes(dirs.cache.as_ref())?;
            Ok(Status {
                project: ProjectId::explicit(&id).map_err(io::Error::other)?,
                pass_bytes,
                trace_bytes,
                run_bytes: dirs.runs.as_ref().map_or(Ok(0), tree_size)?,
                disabled: disabled::list(dirs.cache.as_ref())?,
            })
        })
        .collect()
}

/// Bytes in this project's results store, excluding independently budgeted trace history.
pub fn results_bytes(home: &Home, project: &ProjectId) -> io::Result<u64> {
    let dirs = projects(home, Some(project))?
        .remove(project.as_str())
        .unwrap_or_default();
    Ok(passes::sizes(dirs.cache.as_ref())?.0)
}

fn tree_size(dir: &Folder) -> io::Result<u64> {
    let mut bytes = 0u64;
    for name in fs::entries(dir)? {
        let name = name?;
        if let Some(stat) = fs::stat(dir, &name)? {
            if fs::regular(&stat) {
                bytes = bytes.saturating_add(fs::bytes(&stat));
            } else if fs::directory(&stat)
                && let Some(child) = dir.child(&name)?
            {
                bytes = bytes.saturating_add(tree_size(&child)?);
            }
        }
    }
    Ok(bytes)
}

pub fn prune(
    home: &Home,
    project: Option<&ProjectId>,
    policy: Policy,
    apply: bool,
) -> io::Result<BTreeMap<String, Pruned>> {
    let mode = if apply { Mode::Apply } else { Mode::Preview };
    projects(home, project)?
        .into_iter()
        .map(|(id, dirs)| {
            let mut pruned = Pruned::default();
            passes::prune(dirs.cache.as_ref(), policy, mode, &mut pruned)?;
            Ok((id, pruned))
        })
        .collect()
}

fn projects(home: &Home, selected: Option<&ProjectId>) -> io::Result<BTreeMap<String, Dirs>> {
    let mut projects = BTreeMap::<String, Dirs>::new();
    for area in [Area::Cache, Area::Runs] {
        let Some(root) = Folder::open(&home.path(area))? else {
            continue;
        };
        if let Some(selected) = selected {
            add_project(&mut projects, &root, &selected.folder_name(), area)?;
        } else {
            for name in fs::entries(&root)? {
                let name = name?;
                if let Ok(name) = name.to_str() {
                    add_project(&mut projects, &root, name, area)?;
                }
            }
        }
    }
    Ok(projects)
}

fn add_project(
    projects: &mut BTreeMap<String, Dirs>,
    root: &Folder,
    name: &str,
    area: Area,
) -> io::Result<()> {
    if !fs::stat(root, name)?.is_some_and(|stat| fs::directory(&stat)) {
        return Ok(());
    }
    let Some(folder) = root.child(name)? else {
        return Ok(());
    };
    let Some(id) = claimed_id(&folder.path())? else {
        return Ok(());
    };
    if id.folder_name() != name {
        return Err(io::Error::other(format!(
            "project folder {name} belongs to {id}"
        )));
    }
    let dirs = projects.entry(id.to_string()).or_default();
    match area {
        Area::Cache => dirs.cache = Some(folder),
        Area::Runs => dirs.runs = Some(folder),
        _ => unreachable!(),
    }
    Ok(())
}

fn claimed_id(folder: &Path) -> io::Result<Option<ProjectId>> {
    let path = folder.join(PROJECT_ID_FILE);
    let Some(bytes) = regular::read(&path, MAX_PROJECT_ID_LEN + 1)
        .map_err(|error| io::Error::other(format!("project claim could not be read: {error:?}")))?
    else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    let id = text
        .strip_suffix('\n')
        .ok_or_else(|| io::Error::other("invalid project claim"))?;
    ProjectId::explicit(id).map(Some).map_err(io::Error::other)
}

fn digest(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
