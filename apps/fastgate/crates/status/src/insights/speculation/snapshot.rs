use fastgate_home::{Area, Home, ProjectId, atomic, regular};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

const MAX_PROJECTS: usize = 256;
const MAX_BYTES: usize = 64 << 10;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Saved<T> {
    pub(crate) read_at_ms: u64,
    pub(crate) projects: BTreeMap<String, T>,
}

/// Only the listening service opens a writer. Each evidence stream can flush independently.
pub(super) struct Publisher<T> {
    path: PathBuf,
    saved: Saved<T>,
    dirty: bool,
}

impl<T: Default + DeserializeOwned + Serialize> Publisher<T> {
    pub(super) fn open(home: &Home, name: &str) -> io::Result<Self> {
        Ok(Self {
            path: home.path(Area::Queue).join(name),
            saved: read(home.root(), name)?,
            dirty: false,
        })
    }

    pub(super) fn row(&mut self, project: &ProjectId) -> Option<&mut T> {
        let name = project.as_str();
        if self.saved.projects.len() == MAX_PROJECTS && !self.saved.projects.contains_key(name) {
            return None;
        }
        self.dirty = true;
        Some(self.saved.projects.entry(name.to_owned()).or_default())
    }

    pub(super) fn write(&mut self) -> io::Result<bool> {
        if !self.dirty {
            return Ok(false);
        }
        self.saved.read_at_ms = crate::now_ms();
        let bytes = serde_json::to_vec(&self.saved)?;
        let _ = atomic::write(&self.path, &bytes).map_err(|d| io::Error::other(d.cause))?;
        self.dirty = false;
        Ok(true)
    }
}

pub(super) fn read<T: Default + DeserializeOwned>(home: &Path, name: &str) -> io::Result<Saved<T>> {
    let dir = Area::Queue.path(home);
    match fs::symlink_metadata(&dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::other(
                "the queue insights folder is not a directory",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Saved::default()),
        Err(error) => return Err(error),
    }
    let bytes = regular::read(&dir.join(name), MAX_BYTES).map_err(|_| {
        io::Error::other(format!("the {name} snapshot is not a bounded regular file"))
    })?;
    let Some(bytes) = bytes else {
        return Ok(Saved::default());
    };
    let saved: Saved<T> = serde_json::from_slice(&bytes)?;
    if saved.projects.len() > MAX_PROJECTS
        || saved
            .projects
            .keys()
            .any(|project| ProjectId::explicit(project).is_err())
    {
        return Err(io::Error::other(format!(
            "the {name} snapshot has invalid projects"
        )));
    }
    Ok(saved)
}
