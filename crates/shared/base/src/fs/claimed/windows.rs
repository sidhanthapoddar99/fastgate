//! The Windows folder: its identity is checked on every call, and a reparse point is refused.

use super::Claimed;
use crate::fs::file::{id_from_file, is_link};
use crate::fs::regular;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Component, Path, PathBuf},
};

const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const SHARE_READ_WRITE: u32 = 0x0000_0003;

pub(super) fn claim(path: &Path) -> Result<Claimed, String> {
    std::fs::create_dir(path).map_err(|why| at(path, &why))?;
    open_private(path)
}

pub(super) fn reopen_claim(path: &Path, identity: (u64, u64)) -> Result<Claimed, String> {
    let folder = open_private(path)?;
    if folder.identity() != identity {
        return Err(format!(
            "{} is no longer the claimed run folder",
            path.display()
        ));
    }
    Ok(folder)
}

pub(super) fn open_private(path: &Path) -> Result<Claimed, String> {
    let handle = pin(path).map_err(|why| at(path, &why))?;
    let id = id_from_file(&handle).map_err(|why| at(path, &why))?;
    Ok(Claimed {
        path: path.to_owned(),
        id,
    })
}

pub(super) fn claim_child(folder: &Claimed, name: &str) -> Result<Claimed, String> {
    let child = artifact(folder, name)?;
    let _parent = open(folder)?;
    claim(&child)
}

pub(super) fn new_file(folder: &Claimed, name: &str) -> Result<File, String> {
    let path = artifact(folder, name)?;
    let _parent = open(folder)?;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|why| at(&path, &why))
}

pub(super) fn read_bounded(
    folder: &Claimed,
    name: &str,
    max: usize,
) -> Result<Option<Vec<u8>>, String> {
    let path = artifact(folder, name)?;
    let _parent = open(folder)?;
    let Some(file) = regular::open(&path).map_err(|why| format!("{}: {why:?}", path.display()))?
    else {
        return Ok(None);
    };
    let info = winapi_util::file::information(winapi_util::HandleRef::from_file(&file))
        .map_err(|why| at(&path, &why))?;
    if info.number_of_links() != 1 {
        return Err(format!("{} has another name too", path.display()));
    }
    let mut bytes = Vec::new();
    file.take((max as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|why| at(&path, &why))?;
    if bytes.len() > max {
        return Err(format!("{} exceeded the record limit", path.display()));
    }
    Ok(Some(bytes))
}

pub(super) fn replace(folder: &Claimed, name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = artifact(folder, name)?;
    let _parent = open(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(&folder.path).map_err(|why| at(&path, &why))?;
    temp.write_all(bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|why| at(&path, &why))?;
    temp.persist(&path)
        .map(|_| ())
        .map_err(|why| at(&path, &why.error))
}

pub(super) fn remove(folder: &Claimed, name: &str) -> Result<(), String> {
    let path = artifact(folder, name)?;
    let _parent = open(folder)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(why) => Err(at(&path, &why)),
    }
}

fn open(folder: &Claimed) -> Result<File, String> {
    let directory = pin(&folder.path).map_err(|why| at(&folder.path, &why))?;
    let id = id_from_file(&directory).map_err(|why| at(&folder.path, &why))?;
    if folder.id != id {
        return Err(format!(
            "{} is no longer the folder this run made",
            folder.path.display()
        ));
    }
    Ok(directory)
}

fn artifact(folder: &Claimed, name: &str) -> Result<PathBuf, String> {
    let mut parts = Path::new(name).components();
    if !matches!(parts.next(), Some(Component::Normal(part)) if part == name)
        || parts.next().is_some()
        || name.contains([':', '/', '\\'])
        || name.ends_with(['.', ' '])
    {
        return Err("a run artifact needs a single Windows file name".to_owned());
    }
    Ok(folder.path.join(name))
}

fn pin(path: &Path) -> io::Result<File> {
    let directory = OpenOptions::new()
        .access_mode(0)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = directory.metadata()?;
    if is_link(&metadata) || !metadata.is_dir() {
        return Err(io::Error::other("expected a plain run directory"));
    }
    Ok(directory)
}

fn at(path: &Path, why: &io::Error) -> String {
    format!("{}: {why}", path.display())
}
