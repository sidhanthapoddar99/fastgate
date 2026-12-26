//! Go appends a test name and two numbers before a Unix socket's own name. Keep the
//! working directory beside the usual project caches. Short names locate it, while full
//! claims prevent two projects from ever sharing one by accident.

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

    /// Worktrees need the same path for Go to reuse their results. When the short name
    /// belongs to another project, use the original private folder instead.
    pub fn go_temp(
        &self,
        project: &ProjectId,
    ) -> fastgate_diag::Result<(PathBuf, Option<PathBuf>)> {
        let (cache, _) = self.project_dir(Area::Cache, project)?;
        let legacy = cache.join(CacheShare::GoTemp.name());
        let root = self.go_temp_root(project);
        let short = private(&root)?;
        if let Err(why) = short.write_once(OWNER, project.as_str().as_bytes()) {
            let owner = short.read_bounded(OWNER, crate::MAX_PROJECT_ID_LEN);
            if matches!(owner, Ok(Some(ref id)) if id != project.as_str().as_bytes()) {
                private(&legacy)?;
                return Ok((legacy, None));
            }
            return Err(io_fault(&root, "claimed", &io::Error::other(why)));
        }
        Ok((root, Some(legacy)))
    }
}

fn private(path: &Path) -> fastgate_diag::Result<Claimed> {
    let _ = entry_dir(path)?;
    Claimed::open_private(path).map_err(|why| io_fault(path, "verified", &io::Error::other(why)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_name_collision_keeps_both_owners_and_uses_the_long_path() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::fixture(dir.path().join("home"));
        let project = ProjectId::explicit("example").unwrap();
        let root = home.go_temp_root(&project);
        private(&root).unwrap().write_once(OWNER, b"other").unwrap();
        let (path, _) = home.go_temp(&project).unwrap();
        let (legacy, _) = home.cache_dir(CacheShare::GoTemp, &project).unwrap();
        assert_eq!(path, legacy);
        assert_eq!(std::fs::read(root.join(OWNER)).unwrap(), b"other");
        assert!(home.go_temp_of(&project).unwrap().is_none());
    }
}
