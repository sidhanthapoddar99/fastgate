//! Go appends a test name and two numbers before a Unix socket's own name. Keep the
//! working directory beside the usual project caches. Short names locate it, while full
//! claims prevent two projects or checkouts from ever sharing one by accident.

use super::{Home, entry_dir};
use crate::{Area, CacheShare, ProjectId};
use fastgate_base::fs::{claimed::Claimed, io_fault, regular};
use fastgate_base::hex;
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};

const OWNER: &str = ".owner";

impl Home {
    /// This project's short cache name. No regular project folder starts with a dot.
    pub fn go_temp_root(&self, project: &ProjectId) -> PathBuf {
        let hash = hex::encode(Sha256::digest(project.as_str()));
        self.path(Area::Cache).join(format!(".g{}", &hash[..6]))
    }

    /// The folder to count or remove, only if it belongs to this exact project.
    pub fn go_temp_of(&self, project: &ProjectId) -> io::Result<Option<PathBuf>> {
        let root = self.go_temp_root(project);
        Ok(Self::owns_go_temp(&root, project)?.then_some(root))
    }

    /// The same check for a folder set aside during project removal.
    pub fn owns_go_temp(root: &Path, project: &ProjectId) -> io::Result<bool> {
        match regular::open_plain_dir(root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            result => drop(result?),
        }
        let owner = regular::read(&root.join(OWNER), crate::MAX_PROJECT_ID_LEN)
            .map_err(|why| io::Error::other(format!("cannot read Go folder owner: {why:?}")))?;
        Ok(owner.as_deref() == Some(project.as_str().as_bytes()))
    }

    /// Creates the private link directory for one checkout and names the previous layout
    /// too, so that runs can still retire old link jobs there.
    pub fn go_temp(
        &self,
        project: &ProjectId,
        checkout: &Path,
    ) -> fastgate_diag::Result<(PathBuf, PathBuf)> {
        let (cache, _) = self.project_dir(Area::Cache, project)?;
        let root = self.go_temp_root(project);
        let parent = private(&root)?;
        let hash = hex::encode(Sha256::digest(checkout.as_os_str().as_encoded_bytes()));
        let name = &hash[..6];
        parent
            .write_once(OWNER, project.as_str().as_bytes())
            .and_then(|()| parent.write_once(&format!(".{name}"), hash.as_bytes()))
            .map_err(|why| io_fault(&root, "claimed", &io::Error::other(why)))?;
        let path = root.join(name);
        private(&path)?;
        Ok((path, cache.join(CacheShare::GoTemp.name())))
    }
}

fn private(path: &Path) -> fastgate_diag::Result<Claimed> {
    let _ = entry_dir(path)?;
    Claimed::open_private(path).map_err(|why| io_fault(path, "verified", &io::Error::other(why)))
}
