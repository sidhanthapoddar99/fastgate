//! Inspect and retire only artifacts whose format and ownership fast-gate knows.

mod disabled;
mod fs;
mod passes;
mod runs;

pub use disabled::{Disable, Enable, record_disable, reset_generation};
pub(crate) use disabled::{reset_time, target_marker};
pub use runs::RunActivity;

use fast_gate_home::{Area, Home, MAX_PROJECT_ID_LEN, PROJECT_ID_FILE, ProjectId, atomic, regular};
use fs::Folder;
use serde::Serialize;
use std::{collections::BTreeMap, io, path::Path, time::SystemTime};

pub(crate) fn write_ordinary(path: &Path, bytes: &[u8]) -> io::Result<()> {
    with_ordinary(path, rustix::fs::FlockOperation::LockShared, |path| {
        let _ = atomic::write(path, bytes).map_err(io::Error::other)?;
        Ok(())
    })
}

pub(crate) fn with_ordinary(
    path: &Path,
    mode: rustix::fs::FlockOperation,
    update: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let folder = Folder::open(folder)?.ok_or(io::ErrorKind::NotFound)?;
    if !folder.lock(mode)? {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    let path = folder
        .path()
        .join(path.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    update(&path)
}

pub(crate) const ORDINARY: &str = "ordinary-v2";

#[derive(Clone, Copy)]
pub struct Policy {
    pub keep_days: u32,
    pub max_pass_bytes: u64,
    pub max_trace_bytes: u64,
}

#[derive(Serialize)]
pub struct Status {
    pub project: ProjectId,
    pub pass_bytes: u64,
    pub trace_bytes: u64,
    pub run_bytes: u64,
    pub disabled: Vec<Disable>,
}

#[derive(Default, Debug, Serialize)]
pub struct Pruned {
    pub passes: u64,
    pub traces: u64,
    pub runs: u64,
    pub bytes: u64,
    pub busy: bool,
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
                run_bytes: runs::size(dirs.runs.as_ref())?,
                disabled: disabled::list(dirs.cache.as_ref())?,
            })
        })
        .collect()
}

pub fn enable(home: &Home, project: &ProjectId, name: &str) -> io::Result<Enable> {
    let dirs = projects(home, Some(project))?
        .remove(project.as_str())
        .unwrap_or_default();
    disabled::enable(dirs.cache.as_ref(), name)
}

pub fn prune(
    home: &Home,
    project: Option<&ProjectId>,
    policy: Policy,
    apply: bool,
    now: SystemTime,
) -> io::Result<BTreeMap<String, Pruned>> {
    let queue = home.path(Area::Queue);
    projects(home, project)?
        .into_iter()
        .map(|(id, dirs)| {
            let mut pruned = Pruned::default();
            passes::prune(dirs.cache.as_ref(), policy, apply, &mut pruned)?;
            runs::prune(
                dirs.runs.as_ref(),
                policy.keep_days,
                apply,
                now,
                &mut pruned,
                || runs::queue_idle(&queue, &id),
            )?;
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
