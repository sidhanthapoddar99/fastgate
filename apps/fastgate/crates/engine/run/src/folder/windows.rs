//! Windows run artifacts, pinned to their owning directory while in use.

#[path = "producer.rs"]
mod producer;
pub use fastgate_exec::scratch::Scratch;
pub use producer::Producer;

use fastgate_base::fs::file::{FileId, id_from_file, is_link};

use fastgate_base::fs::regular;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Component, Path, PathBuf},
};

const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const SHARE_READ_WRITE: u32 = 0x0000_0003;

#[derive(Debug, Clone)]
pub struct Folder {
    path: PathBuf,
    id: FileId,
}

impl Folder {
    pub fn claim(path: &Path) -> Result<Self, String> {
        std::fs::create_dir(path).map_err(|why| at(path, &why))?;
        Self::open_private(path)
    }

    pub fn reopen_claim(path: &Path, identity: (u64, u64)) -> Result<Self, String> {
        let folder = Self::open_private(path)?;
        if folder.identity() != identity {
            return Err(format!(
                "{} is no longer the claimed run folder",
                path.display()
            ));
        }
        Ok(folder)
    }

    pub fn open_private(path: &Path) -> Result<Self, String> {
        let handle = pin(path).map_err(|why| at(path, &why))?;
        let id = id_from_file(&handle).map_err(|why| at(path, &why))?;
        Ok(Self {
            path: path.to_owned(),
            id,
        })
    }

    pub fn identity(&self) -> (u64, u64) {
        (self.id.device, self.id.inode)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn claim_child(&self, name: &str) -> Result<Self, String> {
        let child = self.artifact(name)?;
        let _parent = self.open()?;
        Self::claim(&child)
    }

    pub(crate) fn new_file(&self, name: &str) -> Result<File, String> {
        let path = self.artifact(name)?;
        let _parent = self.open()?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|why| at(&path, &why))
    }

    pub fn read(&self, name: &str) -> Result<Option<Vec<u8>>, String> {
        self.read_bounded(name, usize::MAX)
    }

    pub fn read_bounded(&self, name: &str, max: usize) -> Result<Option<Vec<u8>>, String> {
        let path = self.artifact(name)?;
        let _parent = self.open()?;
        let Some(file) =
            regular::open(&path).map_err(|why| format!("{}: {why:?}", path.display()))?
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

    pub fn replace(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self.artifact(name)?;
        let _parent = self.open()?;
        let mut temp =
            tempfile::NamedTempFile::new_in(&self.path).map_err(|why| at(&path, &why))?;
        temp.write_all(bytes)
            .and_then(|()| temp.as_file().sync_all())
            .map_err(|why| at(&path, &why))?;
        temp.persist(&path)
            .map(|_| ())
            .map_err(|why| at(&path, &why.error))
    }

    pub fn remove(&self, name: &str) -> Result<(), String> {
        let path = self.artifact(name)?;
        let _parent = self.open()?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(why) => Err(at(&path, &why)),
        }
    }

    fn open(&self) -> Result<File, String> {
        let directory = pin(&self.path).map_err(|why| at(&self.path, &why))?;
        let id = id_from_file(&directory).map_err(|why| at(&self.path, &why))?;
        if self.id != id {
            return Err(format!(
                "{} is no longer the folder this run made",
                self.path.display()
            ));
        }
        Ok(directory)
    }

    fn artifact(&self, name: &str) -> Result<PathBuf, String> {
        let mut parts = Path::new(name).components();
        if !matches!(parts.next(), Some(Component::Normal(part)) if part == name)
            || parts.next().is_some()
            || name.contains([':', '/', '\\'])
            || name.ends_with(['.', ' '])
        {
            return Err("a run artifact needs a single Windows file name".to_owned());
        }
        Ok(self.path.join(name))
    }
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
